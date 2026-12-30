use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use libhue::{
    BridgeEndpoint, BridgeTrustConfig, DiagnosticResourceType, ErrorCategory, GroupKind,
    HueClient, HueClientOptions, HttpTimeouts, ResourceId, ResourceType, RetryPolicy,
    SmartSceneStartTimeKind, SmartSceneState, Weekday,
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

#[derive(Clone, Debug)]
struct MockResponse {
    status: u16,
    body: String,
}

impl MockResponse {
    fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
        }
    }

    fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }
}

fn ok_envelope(data: Vec<Value>) -> MockResponse {
    MockResponse::ok(
        serde_json::to_string(&json!({"errors": [], "data": data})).expect("envelope"),
    )
}

fn error_body(code: u16, description: &str) -> String {
    serde_json::to_string(&json!({
        "errors": [{"description": description, "type": code}],
        "data": []
    }))
    .expect("error body")
}

fn error_envelope(code: u16, description: &str) -> MockResponse {
    MockResponse::ok(error_body(code, description))
}

fn light_json(id: &str, name: &str, device: &str, on: bool) -> Value {
    json!({
        "id": id,
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": device, "rtype": "device"},
        "metadata": {"name": name, "archetype": "classic_bulb"},
        "on": {"on": on},
        "dimming": {"brightness": 80.0, "min_dim_level": 0.0},
        "color_temperature": {"mirek": 300, "mirek_valid": true},
        "color": {"xy": {"x": 0.3, "y": 0.4}},
        "mode": "normal"
    })
}

fn grouped_light_json(
    id: &str,
    owner_rid: &str,
    owner_rtype: &str,
    on: bool,
    brightness: f64,
    mirek: u16,
) -> Value {
    json!({
        "id": id,
        "type": "grouped_light",
        "id_v1": "/groups/1",
        "owner": {"rid": owner_rid, "rtype": owner_rtype},
        "on": {"on": on},
        "dimming": {"brightness": brightness},
        "color_temperature": {"mirek": mirek},
        "color": {"xy": {"x": 0.45, "y": 0.5}}
    })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Status",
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
    async fn start(routes: Vec<(&str, MockResponse)>) -> Self {
        let route_map: HashMap<String, MockResponse> = routes
            .into_iter()
            .map(|(path, response)| (path.to_owned(), response))
            .collect();
        let routes = Arc::new(route_map);
        let acceptor = server_acceptor();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("local address").port();
        let endpoint = BridgeEndpoint::parse(&format!("127.0.0.1:{port}")).expect("endpoint");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_server = requests.clone();
        let handle = tokio::spawn(async move {
            loop {
                let (socket, _) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(_) => break,
                };
                let _ = serve_connection(
                    socket,
                    acceptor.clone(),
                    routes.clone(),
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

async fn serve_connection(
    socket: TcpStream,
    acceptor: TlsAcceptor,
    routes: Arc<HashMap<String, MockResponse>>,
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
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    requests.lock().expect("requests lock").push(RecordedRequest {
        method,
        target: target.clone(),
        headers,
    });
    let response = routes
        .get(&target)
        .cloned()
        .unwrap_or_else(|| MockResponse::status(404, error_body(404, "not found")));
    let payload = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        reason(response.status),
        response.body.len(),
        response.body
    );
    tls.write_all(payload.as_bytes()).await?;
    tls.flush().await?;
    let _ = tls.shutdown().await;
    Ok(())
}

#[test]
fn bridge_info_returns_typed_bridge_resource() {
    runtime().block_on(async {
        let bridge = json!({
            "id": "bridge-1",
            "type": "bridge",
            "id_v1": "/bridges/1",
            "owner": {"rid": "device-0", "rtype": "device"},
            "bridge_id": "ecb5fafffe0001",
            "time_zone": {"time_zone": "Europe/Berlin"},
            "additive": {"firmware": "1.100.0"}
        });
        let server = MockBridge::start(vec![(
            "/clip/v2/resource/bridge",
            ok_envelope(vec![bridge]),
        )])
        .await;
        let client = client_for(&server);
        let resource = client.bridge_info().await.expect("bridge info");
        assert_eq!(resource.id().as_str(), "bridge-1");
        assert_eq!(resource.resource_type(), ResourceType::Bridge);
        assert_eq!(resource.id_v1(), Some("/bridges/1"));
        assert_eq!(resource.owner().rid().as_str(), "device-0");
        assert_eq!(resource.bridge_id(), "ecb5fafffe0001");
        assert_eq!(
            resource.time_zone().map(|zone| zone.time_zone()),
            Some("Europe/Berlin")
        );
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/clip/v2/resource/bridge");
        assert_eq!(requests[0].header("hue-application-key"), Some(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn light_queries_return_typed_resources() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/light",
                ok_envelope(vec![
                    light_json("light-1", "Desk lamp", "device-1", true),
                    light_json("light-2", "Floor lamp", "device-2", false),
                ]),
            ),
            (
                "/clip/v2/resource/light/light-1",
                ok_envelope(vec![light_json(
                    "light-1",
                    "Desk lamp",
                    "device-1",
                    true,
                )]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let lights = client.list_lights().await.expect("light list");
        assert_eq!(lights.len(), 2);
        assert_eq!(lights[0].id().as_str(), "light-1");
        assert_eq!(lights[0].metadata().name(), "Desk lamp");
        assert_eq!(lights[0].metadata().archetype(), Some("classic_bulb"));
        assert_eq!(lights[0].id_v1(), Some("/lights/1"));
        assert_eq!(lights[0].owner().rid().as_str(), "device-1");
        assert!(lights[0].on().on());
        assert_eq!(lights[0].dimming().expect("dimming").brightness(), 80.0);
        assert_eq!(
            lights[0].dimming().expect("dimming").min_dim_level(),
            Some(0.0)
        );
        assert_eq!(
            lights[0]
                .color_temperature()
                .expect("color temperature")
                .mirek(),
            Some(300)
        );
        assert_eq!(lights[0].color().expect("color").xy().x(), 0.3);
        assert_eq!(lights[0].color().expect("color").xy().y(), 0.4);
        assert_eq!(lights[0].mode(), Some("normal"));
        assert!(!lights[1].on().on());

        let fetched = client
            .get_light(&ResourceId::parse("light-1").expect("id"))
            .await
            .expect("get light");
        assert_eq!(fetched.id().as_str(), "light-1");
        assert_eq!(fetched.metadata().name(), "Desk lamp");

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/clip/v2/resource/light");
        assert_eq!(requests[1].target, "/clip/v2/resource/light/light-1");
        assert!(requests.iter().all(|request| request.method == "GET"));
        assert!(
            requests
                .iter()
                .all(|request| request.header("hue-application-key") == Some(APP_KEY))
        );
        server.stop().await;
    });
}

#[test]
fn list_queries_return_empty_lists() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            ("/clip/v2/resource/light", ok_envelope(vec![])),
            ("/clip/v2/resource/room", ok_envelope(vec![])),
            ("/clip/v2/resource/zone", ok_envelope(vec![])),
            ("/clip/v2/resource/grouped_light", ok_envelope(vec![])),
            ("/clip/v2/resource/scene", ok_envelope(vec![])),
        ])
        .await;
        let client = client_for(&server);
        assert!(client.list_lights().await.expect("lights").is_empty());
        assert!(client.list_rooms().await.expect("rooms").is_empty());
        assert!(client.list_zones().await.expect("zones").is_empty());
        assert!(
            client
                .list_grouped_lights()
                .await
                .expect("grouped lights")
                .is_empty()
        );
        assert!(client.list_scenes().await.expect("scenes").is_empty());
        assert!(client.list_groups().await.expect("groups").is_empty());
        assert_eq!(server.requests().len(), 9);
        server.stop().await;
    });
}

#[test]
fn missing_resources_map_to_not_found() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/light/light-http-404",
                MockResponse::status(404, error_body(404, "not found")),
            ),
            (
                "/clip/v2/resource/light/light-envelope-404",
                error_envelope(404, "resource missing"),
            ),
            (
                "/clip/v2/resource/light/light-empty",
                ok_envelope(vec![]),
            ),
            (
                "/clip/v2/resource/bridge",
                ok_envelope(vec![]),
            ),
            (
                "/clip/v2/resource/room",
                ok_envelope(vec![]),
            ),
            (
                "/clip/v2/resource/zone",
                ok_envelope(vec![]),
            ),
            (
                "/clip/v2/resource/grouped_light",
                ok_envelope(vec![]),
            ),
            (
                "/clip/v2/resource/light",
                ok_envelope(vec![]),
            ),
        ])
        .await;
        let client = client_for(&server);
        for id in ["light-http-404", "light-envelope-404", "light-empty"] {
            let error = client
                .get_light(&ResourceId::parse(id).expect("id"))
                .await
                .expect_err("missing light");
            assert_eq!(error.category(), ErrorCategory::NotFound, "id {id}");
            assert!(error.context().contains("not found"));
            assert!(!format!("{error} {error:?}").contains(APP_KEY));
        }
        let error = client.bridge_info().await.expect_err("missing bridge");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("not found"));
        let secret_id = ResourceId::parse(APP_KEY).expect("secret-shaped id");
        let error = client
            .get_light(&secret_id)
            .await
            .expect_err("unrouted secret-shaped id");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert!(error.context().contains("[REDACTED]"));
        let error = client
            .get_group(&ResourceId::parse("group-missing").expect("id"))
            .await
            .expect_err("missing group");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("group group-missing was not found"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn malformed_responses_return_protocol_errors_without_secrets() {
    runtime().block_on(async {
        let secret_shape = serde_json::to_string(&json!({
            "errors": [],
            "data": [{
                "id": "light-secret",
                "type": "light",
                "owner": {"rid": "device-1", "rtype": "device"},
                "metadata": {"name": "Secret shape"},
                "on": APP_KEY
            }]
        }))
        .expect("secret shape");
        let wrong_type = serde_json::to_string(&json!({
            "errors": [],
            "data": [{
                "id": "light-wrong-type",
                "type": "room",
                "owner": {"rid": "device-1", "rtype": "device"},
                "metadata": {"name": "Wrong type"},
                "on": {"on": true}
            }]
        }))
        .expect("wrong type");
        let multiple = serde_json::to_string(&json!({
            "errors": [],
            "data": [
                light_json("light-a", "A", "device-a", true),
                light_json("light-b", "B", "device-b", false)
            ]
        }))
        .expect("multiple");
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/light",
                MockResponse::ok("not json"),
            ),
            (
                "/clip/v2/resource/light/light-shape",
                MockResponse::ok(
                    r#"{"errors":[],"data":[{"id":"light-shape","type":"light"}]}"#,
                ),
            ),
            (
                "/clip/v2/resource/light/light-secret",
                MockResponse::ok(secret_shape),
            ),
            (
                "/clip/v2/resource/light/light-wrong-type",
                MockResponse::ok(wrong_type),
            ),
            (
                "/clip/v2/resource/light/light-multiple",
                MockResponse::ok(multiple),
            ),
        ])
        .await;
        let client = client_for(&server);
        let error = client.list_lights().await.expect_err("malformed JSON");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("failed to decode light list response"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .get_light(&ResourceId::parse("light-shape").expect("id"))
            .await
            .expect_err("missing required fields");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("failed to decode"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .get_light(&ResourceId::parse("light-secret").expect("id"))
            .await
            .expect_err("secret shape");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert!(error.context().contains("[REDACTED]"));

        let error = client
            .get_light(&ResourceId::parse("light-wrong-type").expect("id"))
            .await
            .expect_err("wrong resource type");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(
            error
                .context()
                .contains("unexpected resource type room")
        );
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .get_light(&ResourceId::parse("light-multiple").expect("id"))
            .await
            .expect_err("multiple resources");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("contained 2 resources"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn unauthorized_and_bridge_error_responses_are_stable_and_secret_free() {
    runtime().block_on(async {
        for status in [401_u16, 403_u16] {
            let server = MockBridge::start(vec![(
                "/clip/v2/resource/light",
                MockResponse::status(status, error_body(status, APP_KEY)),
            )])
            .await;
            let client = client_for(&server);
            let error = client.list_lights().await.expect_err("unauthorized");
            assert_eq!(error.category(), ErrorCategory::Http);
            assert_eq!(error.status_code(), Some(status));
            assert!(error.context().contains("HTTP"));
            assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains(APP_KEY));
            assert_eq!(server.requests().len(), 1);
            server.stop().await;
        }

        let server = MockBridge::start(vec![(
            "/clip/v2/resource/light",
            error_envelope(400, APP_KEY),
        )])
        .await;
        let client = client_for(&server);
        let error = client.list_lights().await.expect_err("bridge error");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(400));
        assert!(
            error
                .context()
                .contains("bridge reported error 400 for light list")
        );
        assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert_eq!(server.requests().len(), 1);
        server.stop().await;
    });
}

#[test]
fn bridge_error_envelopes_carry_all_redacted_diagnostics() {
    runtime().block_on(async {
        let body = serde_json::to_string(&json!({
            "errors": [
                {"description": "first failure", "type": 400},
                {"description": APP_KEY, "type": 400}
            ],
            "data": []
        }))
        .expect("error body");
        let server = MockBridge::start(vec![(
            "/clip/v2/resource/light",
            MockResponse::ok(body),
        )])
        .await;
        let client = client_for(&server);
        let error = client.list_lights().await.expect_err("rejected envelope");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(400));
        assert_eq!(
            error.diagnostics(),
            &["first failure".to_owned(), "[REDACTED]".to_owned()]
        );
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn list_groups_stops_on_first_failing_collection_query() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![(
            "/clip/v2/resource/room",
            MockResponse::status(401, error_body(401, APP_KEY)),
        )])
        .await;
        let client = client_for(&server);
        let error = client.list_groups().await.expect_err("rooms failed");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(401));
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/clip/v2/resource/room");
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn list_groups_maps_rooms_zones_children_and_grouped_light_state() {
    runtime().block_on(async {
        let rooms = vec![
            json!({
                "id": "room-1",
                "type": "room",
                "id_v1": "/groups/1",
                "children": [
                    {"rid": "device-1", "rtype": "device"},
                    {"rid": "device-2", "rtype": "device"},
                    {"rid": "device-missing", "rtype": "device"}
                ],
                "services": [{"rid": "gl-room-1", "rtype": "grouped_light"}],
                "metadata": {"name": "Living", "archetype": "living_room"}
            }),
            json!({
                "id": "room-2",
                "type": "room",
                "id_v1": "/groups/2",
                "children": [{"rid": "device-3", "rtype": "device"}],
                "services": [],
                "metadata": {"name": "Bedroom", "archetype": "bedroom"}
            }),
        ];
        let zones = vec![json!({
            "id": "zone-1",
            "type": "zone",
            "id_v1": "/groups/3",
            "children": [
                {"rid": "light-1", "rtype": "light"},
                {"rid": "light-3", "rtype": "light"},
                {"rid": "device-2", "rtype": "device"}
            ],
            "services": [{"rid": "gl-zone-1", "rtype": "grouped_light"}],
            "metadata": {"name": "Zone", "archetype": "ata_zone"}
        })];
        let grouped_lights = vec![
            grouped_light_json("gl-room-1", "room-1", "room", true, 75.0, 300),
            grouped_light_json("gl-room-2", "room-2", "room", false, 20.0, 400),
            grouped_light_json("gl-zone-1", "zone-1", "zone", true, 55.0, 250),
        ];
        let lights = vec![
            light_json("light-1", "Lamp one", "device-1", true),
            light_json("light-2", "Lamp two", "device-2", false),
            light_json("light-3", "Lamp three", "device-3", true),
            light_json("light-4", "Orphan", "device-9", false),
        ];
        let server = MockBridge::start(vec![
            ("/clip/v2/resource/room", ok_envelope(rooms)),
            ("/clip/v2/resource/zone", ok_envelope(zones)),
            (
                "/clip/v2/resource/grouped_light",
                ok_envelope(grouped_lights),
            ),
            ("/clip/v2/resource/light", ok_envelope(lights)),
        ])
        .await;
        let client = client_for(&server);
        let groups = client.list_groups().await.expect("groups");
        assert_eq!(groups.len(), 3);

        assert_eq!(groups[0].kind(), GroupKind::Room);
        assert_eq!(groups[0].id().as_str(), "room-2");
        assert_eq!(groups[0].name(), "Bedroom");
        assert_eq!(groups[0].archetype(), Some("bedroom"));
        assert_eq!(groups[0].child_light_ids().len(), 1);
        assert_eq!(groups[0].child_light_ids()[0].as_str(), "light-3");
        let state = groups[0].grouped_light().expect("room-2 state");
        assert_eq!(state.id().as_str(), "gl-room-2");
        assert!(!state.on().on());
        assert_eq!(state.dimming().expect("dimming").brightness(), 20.0);
        assert_eq!(
            state.color_temperature().expect("temperature").mirek(),
            Some(400)
        );

        assert_eq!(groups[1].kind(), GroupKind::Room);
        assert_eq!(groups[1].id().as_str(), "room-1");
        assert_eq!(groups[1].name(), "Living");
        assert_eq!(groups[1].archetype(), Some("living_room"));
        let child_ids: Vec<&str> = groups[1]
            .child_light_ids()
            .iter()
            .map(|id| id.as_str())
            .collect();
        assert_eq!(child_ids, vec!["light-1", "light-2"]);
        let state = groups[1].grouped_light().expect("room-1 state");
        assert_eq!(state.id().as_str(), "gl-room-1");
        assert!(state.on().on());
        assert_eq!(state.dimming().expect("dimming").brightness(), 75.0);
        assert_eq!(
            state.color_temperature().expect("temperature").mirek(),
            Some(300)
        );
        assert_eq!(state.color().expect("color").xy().x(), 0.45);

        assert_eq!(groups[2].kind(), GroupKind::Zone);
        assert_eq!(groups[2].id().as_str(), "zone-1");
        assert_eq!(groups[2].name(), "Zone");
        assert_eq!(groups[2].archetype(), Some("ata_zone"));
        let child_ids: Vec<&str> = groups[2]
            .child_light_ids()
            .iter()
            .map(|id| id.as_str())
            .collect();
        assert_eq!(child_ids, vec!["light-1", "light-2", "light-3"]);
        let state = groups[2].grouped_light().expect("zone-1 state");
        assert_eq!(state.id().as_str(), "gl-zone-1");
        assert!(state.on().on());
        assert_eq!(state.dimming().expect("dimming").brightness(), 55.0);
        assert_eq!(
            state.color_temperature().expect("temperature").mirek(),
            Some(250)
        );

        let targets: Vec<String> = server
            .requests()
            .into_iter()
            .map(|request| request.target)
            .collect();
        assert_eq!(
            targets,
            vec![
                "/clip/v2/resource/room",
                "/clip/v2/resource/zone",
                "/clip/v2/resource/grouped_light",
                "/clip/v2/resource/light"
            ]
        );

        let zone = client
            .get_group(&ResourceId::parse("zone-1").expect("id"))
            .await
            .expect("get group");
        assert_eq!(zone, groups[2]);
        assert_eq!(server.requests().len(), 8);
        server.stop().await;
    });
}

#[test]
fn group_mapping_handles_room_without_light_and_grouped_light_owner() {
    runtime().block_on(async {
        let rooms = vec![
            json!({
                "id": "room-empty",
                "type": "room",
                "children": [{"rid": "device-9", "rtype": "device"}],
                "services": [{"rid": "gl-orphan", "rtype": "grouped_light"}],
                "metadata": {"name": "Empty"}
            }),
            json!({
                "id": "room-a",
                "type": "room",
                "children": [],
                "services": [],
                "metadata": {"name": "Owner"}
            }),
        ];
        let zones = vec![json!({
            "id": "zone-a",
            "type": "zone",
            "children": [],
            "services": [{"rid": "gl-zone-mismatch", "rtype": "grouped_light"}],
            "metadata": {"name": "Zone Mismatch"}
        })];
        let grouped_lights = vec![
            grouped_light_json("gl-a", "room-a", "room", true, 10.0, 200),
            grouped_light_json("gl-orphan", "room-other", "room", true, 20.0, 210),
            grouped_light_json("gl-zone-mismatch", "zone-a", "room", true, 30.0, 220),
        ];
        let server = MockBridge::start(vec![
            ("/clip/v2/resource/room", ok_envelope(rooms)),
            ("/clip/v2/resource/zone", ok_envelope(zones)),
            (
                "/clip/v2/resource/grouped_light",
                ok_envelope(grouped_lights),
            ),
            ("/clip/v2/resource/light", ok_envelope(vec![])),
        ])
        .await;
        let client = client_for(&server);
        let groups = client.list_groups().await.expect("groups");
        assert_eq!(groups.len(), 3);

        assert_eq!(groups[0].id().as_str(), "room-empty");
        assert!(groups[0].child_light_ids().is_empty());
        assert!(groups[0].grouped_light().is_none());

        assert_eq!(groups[1].id().as_str(), "room-a");
        assert!(groups[1].child_light_ids().is_empty());
        assert_eq!(
            groups[1]
                .grouped_light()
                .expect("owner-matched state")
                .id()
                .as_str(),
            "gl-a"
        );

        assert_eq!(groups[2].id().as_str(), "zone-a");
        assert_eq!(groups[2].kind(), GroupKind::Zone);
        assert!(groups[2].grouped_light().is_none());

        let error = client
            .get_group(&ResourceId::parse("missing-group").expect("id"))
            .await
            .expect_err("missing group");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        server.stop().await;
    });
}

#[test]
fn list_scenes_returns_typed_scene_resources() {
    runtime().block_on(async {
        let scenes = vec![
            json!({
                "id": "scene-1",
                "type": "scene",
                "id_v1": "/scenes/1",
                "actions": [{
                    "target": {"rid": "light-1", "rtype": "light"},
                    "action": {
                        "on": {"on": true},
                        "dimming": {"brightness": 60.0},
                        "color_temperature": {"mirek": 350},
                        "color": {"xy": {"x": 0.5, "y": 0.4}}
                    }
                }],
                "group": {"rid": "room-1", "rtype": "room"},
                "metadata": {"name": "Relax"},
                "palette": {"color": [], "dimming": [{"brightness": 60.0}]},
                "speed": 0.5,
                "auto_dynamic": false,
                "status": {"active": "static"}
            }),
            json!({
                "id": "scene-2",
                "type": "scene",
                "actions": [],
                "group": {"rid": "zone-1", "rtype": "zone"},
                "metadata": {"name": "Bright"},
                "speed": 0.0,
                "auto_dynamic": true,
                "status": {"active": "inactive"}
            }),
        ];
        let server = MockBridge::start(vec![(
            "/clip/v2/resource/scene",
            ok_envelope(scenes),
        )])
        .await;
        let client = client_for(&server);
        let parsed = client.list_scenes().await.expect("scenes");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id().as_str(), "scene-1");
        assert_eq!(parsed[0].resource_type(), ResourceType::Scene);
        assert_eq!(parsed[0].id_v1(), Some("/scenes/1"));
        assert_eq!(parsed[0].metadata().name(), "Relax");
        assert_eq!(parsed[0].group().rid().as_str(), "room-1");
        assert_eq!(parsed[0].group().rtype(), "room");
        assert_eq!(parsed[0].speed(), Some(0.5));
        assert_eq!(parsed[0].auto_dynamic(), Some(false));
        assert_eq!(
            parsed[0].status().map(|status| status.active()),
            Some("static")
        );
        assert_eq!(parsed[0].actions().len(), 1);
        let action = &parsed[0].actions()[0];
        assert_eq!(action.target().rid().as_str(), "light-1");
        assert_eq!(action.target().rtype(), "light");
        assert!(action.action().on().expect("on").on());
        assert_eq!(
            action.action().dimming().expect("dimming").brightness(),
            60.0
        );
        assert_eq!(
            action
                .action()
                .color_temperature()
                .expect("temperature")
                .mirek(),
            Some(350)
        );
        assert_eq!(
            action.action().color().expect("color").xy().y(),
            0.4
        );

        assert_eq!(parsed[1].id().as_str(), "scene-2");
        assert_eq!(parsed[1].id_v1(), None);
        assert!(parsed[1].actions().is_empty());
        assert_eq!(parsed[1].group().rtype(), "zone");
        assert_eq!(parsed[1].metadata().name(), "Bright");
        assert_eq!(parsed[1].speed(), Some(0.0));
        assert_eq!(parsed[1].auto_dynamic(), Some(true));
        assert_eq!(
            parsed[1].status().map(|status| status.active()),
            Some("inactive")
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/clip/v2/resource/scene");
        assert_eq!(requests[0].header("hue-application-key"), Some(APP_KEY));
        server.stop().await;
    });
}


#[test]
fn scheduling_resource_lists_and_gets_return_typed_resources() {
    runtime().block_on(async {
        let smart_scene = json!({
            "id": "smart-1",
            "type": "smart_scene",
            "id_v1": "/smart_scene/1",
            "metadata": {"name": "Morning ramp"},
            "group": {"rid": "room-1", "rtype": "room"},
            "week_timeslots": [{
                "recurrence": ["monday"],
                "timeslots": [{
                    "start_time": {"kind": "sunset"},
                    "target": {"rid": "scene-1", "rtype": "scene"}
                }]
            }],
            "transition_duration": 300000,
            "state": "active"
        });
        let behavior_script = json!({
            "id": "script-1",
            "type": "behavior_script",
            "metadata": {"name": "Wake up", "category": "light"},
            "description": "Wake up gently",
            "version": "1.0.0",
            "configuration_schema": {"type": "object", "required": ["where"]}
        });
        let behavior_instance = json!({
            "id": "instance-1",
            "type": "behavior_instance",
            "script_id": "script-1",
            "enabled": true,
            "configuration": {"where": []},
            "metadata": {"name": "Wake"},
            "status": "running",
            "dependees": [{
                "target": {"rid": "light-1", "rtype": "light"},
                "level": "critical",
                "type": "ResourceDependee"
            }]
        });
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/smart_scene",
                ok_envelope(vec![smart_scene.clone()]),
            ),
            (
                "/clip/v2/resource/smart_scene/smart-1",
                ok_envelope(vec![smart_scene.clone()]),
            ),
            (
                "/clip/v2/resource/behavior_script",
                ok_envelope(vec![behavior_script.clone()]),
            ),
            (
                "/clip/v2/resource/behavior_script/script-1",
                ok_envelope(vec![behavior_script.clone()]),
            ),
            (
                "/clip/v2/resource/behavior_instance",
                ok_envelope(vec![behavior_instance.clone()]),
            ),
            (
                "/clip/v2/resource/behavior_instance/instance-1",
                ok_envelope(vec![behavior_instance.clone()]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let smart_scenes = client.list_smart_scenes().await.expect("smart scenes");
        assert_eq!(smart_scenes.len(), 1);
        assert_eq!(smart_scenes[0].id().as_str(), "smart-1");
        assert_eq!(smart_scenes[0].resource_type(), ResourceType::SmartScene);
        assert_eq!(smart_scenes[0].metadata().name(), "Morning ramp");
        assert_eq!(
            smart_scenes[0].week_timeslots()[0].recurrence(),
            &[Weekday::Monday]
        );
        assert_eq!(
            smart_scenes[0].week_timeslots()[0].timeslots()[0]
                .start_time()
                .kind(),
            SmartSceneStartTimeKind::Sunset
        );
        assert_eq!(smart_scenes[0].state(), SmartSceneState::Active);
        assert_eq!(smart_scenes[0].transition_duration(), Some(300000));
        let smart_scene = client
            .get_smart_scene(&ResourceId::parse("smart-1").expect("id"))
            .await
            .expect("smart scene");
        assert_eq!(smart_scene, smart_scenes[0]);

        let scripts = client.list_behavior_scripts().await.expect("scripts");
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0].id().as_str(), "script-1");
        assert_eq!(scripts[0].resource_type(), ResourceType::BehaviorScript);
        assert_eq!(
            scripts[0].metadata().and_then(|metadata| metadata.name()),
            Some("Wake up")
        );
        assert!(scripts[0].configuration_schema().is_some());
        let script = client
            .get_behavior_script(&ResourceId::parse("script-1").expect("id"))
            .await
            .expect("script");
        assert_eq!(script, scripts[0]);

        let instances = client
            .list_behavior_instances()
            .await
            .expect("instances");
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].id().as_str(), "instance-1");
        assert_eq!(instances[0].resource_type(), ResourceType::BehaviorInstance);
        assert_eq!(
            instances[0].script_id().map(|id| id.as_str()),
            Some("script-1")
        );
        assert_eq!(instances[0].enabled(), Some(true));
        assert_eq!(instances[0].status(), Some("running"));
        assert_eq!(
            instances[0].dependees().expect("dependees")[0]
                .target()
                .rid()
                .as_str(),
            "light-1"
        );
        let instance = client
            .get_behavior_instance(&ResourceId::parse("instance-1").expect("id"))
            .await
            .expect("instance");
        assert_eq!(instance, instances[0]);

        let targets: Vec<String> = server
            .requests()
            .into_iter()
            .map(|request| request.target)
            .collect();
        assert_eq!(
            targets,
            vec![
                "/clip/v2/resource/smart_scene",
                "/clip/v2/resource/smart_scene/smart-1",
                "/clip/v2/resource/behavior_script",
                "/clip/v2/resource/behavior_script/script-1",
                "/clip/v2/resource/behavior_instance",
                "/clip/v2/resource/behavior_instance/instance-1",
            ]
        );
        server.stop().await;
    });
}

#[test]
fn scheduling_resource_reads_report_protocol_errors_and_redact_secrets() {
    runtime().block_on(async {
        let wrong_type = json!({
            "id": "smart-1",
            "type": "scene",
            "metadata": {"name": "Wrong type"},
            "group": {"rid": "room-1", "rtype": "room"},
            "week_timeslots": [],
            "state": "active"
        });
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/smart_scene",
                ok_envelope(vec![wrong_type.clone()]),
            ),
            (
                "/clip/v2/resource/smart_scene/smart-bad",
                ok_envelope(vec![wrong_type]),
            ),
            (
                "/clip/v2/resource/behavior_instance",
                error_envelope(400, APP_KEY),
            ),
            (
                "/clip/v2/resource/behavior_script/missing",
                error_envelope(404, "missing script"),
            ),
        ])
        .await;
        let client = client_for(&server);

        let error = client
            .list_smart_scenes()
            .await
            .expect_err("wrong smart scene list type");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error
            .context()
            .contains("unexpected resource type scene"));

        let error = client
            .get_smart_scene(&ResourceId::parse("smart-bad").expect("id"))
            .await
            .expect_err("wrong smart scene get type");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error
            .context()
            .contains("unexpected resource type scene"));

        let error = client
            .list_behavior_instances()
            .await
            .expect_err("behavior instance error envelope");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(400));
        assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
        assert!(error
            .context()
            .contains("bridge reported error 400 for behavior instance list"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .get_behavior_script(&ResourceId::parse("missing").expect("id"))
            .await
            .expect_err("missing behavior script");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("behavior script missing was not found"));
        server.stop().await;
    });
}

#[test]
fn diagnostic_resource_allowlist_and_raw_reads_are_bounded() {
    runtime().block_on(async {
        for (value, expected) in [
            ("device", DiagnosticResourceType::Device),
            ("zigbee_connectivity", DiagnosticResourceType::ZigbeeConnectivity),
            ("zigbee_device_discovery", DiagnosticResourceType::ZigbeeDeviceDiscovery),
            ("device_power", DiagnosticResourceType::DevicePower),
            ("device_software_update", DiagnosticResourceType::DeviceSoftwareUpdate),
        ] {
            assert_eq!(
                DiagnosticResourceType::parse(value).expect("allowed diagnostic type"),
                expected
            );
            assert_eq!(expected.as_str(), value);
            assert!(DiagnosticResourceType::ALL.contains(&expected));
        }
        let error = DiagnosticResourceType::parse("light").expect_err("disallowed type");
        assert_eq!(error.category(), ErrorCategory::Validation);
        for allowed in [
            "device",
            "zigbee_connectivity",
            "zigbee_device_discovery",
            "device_power",
            "device_software_update",
        ] {
            assert!(error.context().contains(allowed));
        }

        let device = json!({
            "id": "device-1",
            "type": "device",
            "product_data": {"product_name": "Hue bulb"},
            "metadata": {"name": "Lamp"},
            "services": [{"rid": "light-1", "rtype": "light"}]
        });
        let power = json!({
            "id": "power-1",
            "type": "device_power",
            "power_state": {"battery_level": 80, "battery_state": "normal"},
            "owner": {"rid": "device-1", "rtype": "device"}
        });
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/device",
                ok_envelope(vec![device.clone()]),
            ),
            (
                "/clip/v2/resource/device_power/power-1",
                ok_envelope(vec![power.clone()]),
            ),
            (
                "/clip/v2/resource/zigbee_connectivity",
                ok_envelope(vec![json!({"id": "zigbee-1", "type": "light"})]),
            ),
            (
                "/clip/v2/resource/device_software_update/bad-id",
                ok_envelope(vec![json!({"id": "other-id", "type": "device_software_update"})]),
            ),
            (
                "/clip/v2/resource/device_power",
                error_envelope(400, APP_KEY),
            ),
        ])
        .await;
        let client = client_for(&server);

        let devices = client
            .list_diagnostic_resources(DiagnosticResourceType::Device)
            .await
            .expect("device list");
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id().as_str(), "device-1");
        assert_eq!(devices[0].resource_type(), "device");
        assert_eq!(
            devices[0]
                .field("product_data")
                .and_then(|value| value.get("product_name"))
                .and_then(|value| value.as_str()),
            Some("Hue bulb")
        );
        assert_eq!(devices[0].to_json()["type"], "device");

        let power = client
            .get_diagnostic_resource(
                DiagnosticResourceType::DevicePower,
                &ResourceId::parse("power-1").expect("id"),
            )
            .await
            .expect("device power");
        assert_eq!(power.id().as_str(), "power-1");
        assert_eq!(power.resource_type(), "device_power");
        assert_eq!(
            power
                .field("power_state")
                .and_then(|value| value.get("battery_level"))
                .and_then(|value| value.as_u64()),
            Some(80)
        );

        let error = client
            .list_diagnostic_resources(DiagnosticResourceType::ZigbeeConnectivity)
            .await
            .expect_err("wrong diagnostic type");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("unexpected resource type light"));

        let error = client
            .get_diagnostic_resource(
                DiagnosticResourceType::DeviceSoftwareUpdate,
                &ResourceId::parse("bad-id").expect("id"),
            )
            .await
            .expect_err("mismatched diagnostic id");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error
            .context()
            .contains("did not match the requested resource"));

        let error = client
            .list_diagnostic_resources(DiagnosticResourceType::DevicePower)
            .await
            .expect_err("diagnostic error envelope");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(400));
        assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .get_diagnostic_resource(
                DiagnosticResourceType::Device,
                &ResourceId::parse("missing").expect("id"),
            )
            .await
            .expect_err("missing diagnostic resource");
        assert_eq!(error.category(), ErrorCategory::NotFound);

        let targets: Vec<String> = server
            .requests()
            .into_iter()
            .map(|request| request.target)
            .collect();
        assert_eq!(
            targets,
            vec![
                "/clip/v2/resource/device",
                "/clip/v2/resource/device_power/power-1",
                "/clip/v2/resource/zigbee_connectivity",
                "/clip/v2/resource/device_software_update/bad-id",
                "/clip/v2/resource/device_power",
                "/clip/v2/resource/device/missing",
            ]
        );
        server.stop().await;
    });
}

#[test]
fn zigbee_device_discovery_typed_and_diagnostic_reads_decode_resources() {
    runtime().block_on(async {
        let discovery = json!({
            "id": "disc-1",
            "type": "zigbee_device_discovery",
            "id_v1": "/discovery/1",
            "owner": {"rid": "bridge-1", "rtype": "bridge"},
            "status": "ready",
            "action": {
                "action_type_values": ["search", "search_allow_default_link_key"]
            }
        });
        let older_firmware = json!({
            "id": "disc-2",
            "type": "zigbee_device_discovery",
            "owner": {"rid": "bridge-1", "rtype": "bridge"},
            "status": "active"
        });
        let server = MockBridge::start(vec![
            (
                "/clip/v2/resource/zigbee_device_discovery",
                ok_envelope(vec![discovery.clone(), older_firmware.clone()]),
            ),
            (
                "/clip/v2/resource/zigbee_device_discovery/disc-1",
                ok_envelope(vec![discovery.clone()]),
            ),
            (
                "/clip/v2/resource/zigbee_device_discovery/disc-2",
                ok_envelope(vec![older_firmware.clone()]),
            ),
        ])
        .await;
        let client = client_for(&server);

        let discoveries = client
            .list_zigbee_device_discoveries()
            .await
            .expect("zigbee discovery list");
        assert_eq!(discoveries.len(), 2);
        assert_eq!(discoveries[0].id().as_str(), "disc-1");
        assert_eq!(
            discoveries[0].resource_type(),
            ResourceType::ZigbeeDeviceDiscovery
        );
        assert_eq!(discoveries[0].id_v1(), Some("/discovery/1"));
        assert_eq!(discoveries[0].owner().rid().as_str(), "bridge-1");
        assert_eq!(discoveries[0].status(), "ready");
        assert_eq!(
            discoveries[0]
                .action()
                .expect("discovery action")
                .action_type_values(),
            Some(
                ["search".to_owned(), "search_allow_default_link_key".to_owned()].as_slice()
            )
        );
        assert_eq!(discoveries[1].id().as_str(), "disc-2");
        assert_eq!(discoveries[1].status(), "active");
        assert!(discoveries[1].action().is_none());

        let single = client
            .get_zigbee_device_discovery(&ResourceId::parse("disc-1").expect("id"))
            .await
            .expect("zigbee discovery get");
        assert_eq!(single, discoveries[0]);
        let older = client
            .get_zigbee_device_discovery(&ResourceId::parse("disc-2").expect("id"))
            .await
            .expect("older zigbee discovery get");
        assert_eq!(older, discoveries[1]);

        let diagnostic = client
            .list_diagnostic_resources(DiagnosticResourceType::ZigbeeDeviceDiscovery)
            .await
            .expect("diagnostic discovery list");
        assert_eq!(diagnostic.len(), 2);
        assert_eq!(diagnostic[0].resource_type(), "zigbee_device_discovery");
        let decoded = diagnostic[0]
            .decode::<libhue::ZigbeeDeviceDiscoveryResource>()
            .expect("decode discovery resource");
        assert_eq!(decoded.status(), "ready");

        let raw_single = client
            .get_diagnostic_resource(
                DiagnosticResourceType::ZigbeeDeviceDiscovery,
                &ResourceId::parse("disc-2").expect("id"),
            )
            .await
            .expect("diagnostic discovery get");
        assert_eq!(raw_single.resource_type(), "zigbee_device_discovery");
        assert_eq!(
            raw_single.to_json()["status"],
            serde_json::Value::String("active".to_owned())
        );

        let targets: Vec<String> = server
            .requests()
            .into_iter()
            .map(|request| request.target)
            .collect();
        assert_eq!(
            targets,
            vec![
                "/clip/v2/resource/zigbee_device_discovery",
                "/clip/v2/resource/zigbee_device_discovery/disc-1",
                "/clip/v2/resource/zigbee_device_discovery/disc-2",
                "/clip/v2/resource/zigbee_device_discovery",
                "/clip/v2/resource/zigbee_device_discovery/disc-2",
            ]
        );
        server.stop().await;
    });
}

#[test]
fn room_zone_and_grouped_light_single_reads_return_typed_resources() {
    runtime().block_on(async {
        let room = json!({
            "id": "room-1",
            "type": "room",
            "id_v1": "/groups/1",
            "children": [{"rid": "device-1", "rtype": "device"}],
            "services": [{"rid": "gl-1", "rtype": "grouped_light"}],
            "metadata": {"name": "Living", "archetype": "living_room"}
        });
        let zone = json!({
            "id": "zone-1",
            "type": "zone",
            "children": [{"rid": "light-1", "rtype": "light"}],
            "services": [{"rid": "gl-zone-1", "rtype": "grouped_light"}],
            "metadata": {"name": "Kitchen zone", "archetype": "kitchen"}
        });
        let grouped = grouped_light_json("gl-1", "room-1", "room", true, 75.0, 300);
        let server = MockBridge::start(vec![
            ("/clip/v2/resource/room/room-1", ok_envelope(vec![room])),
            ("/clip/v2/resource/zone/zone-1", ok_envelope(vec![zone])),
            (
                "/clip/v2/resource/grouped_light/gl-1",
                ok_envelope(vec![grouped]),
            ),
            (
                "/clip/v2/resource/room/room-wrong",
                ok_envelope(vec![json!({
                    "id": "room-wrong",
                    "type": "zone",
                    "children": [],
                    "services": [],
                    "metadata": {"name": "Wrong"}
                })]),
            ),
            (
                "/clip/v2/resource/zone/zone-missing",
                error_envelope(404, "resource missing"),
            ),
        ])
        .await;
        let client = client_for(&server);

        let fetched_room = client
            .get_room(&ResourceId::parse("room-1").expect("id"))
            .await
            .expect("room");
        assert_eq!(fetched_room.id().as_str(), "room-1");
        assert_eq!(fetched_room.resource_type(), ResourceType::Room);
        assert_eq!(fetched_room.id_v1(), Some("/groups/1"));
        assert_eq!(fetched_room.metadata().name(), "Living");
        assert_eq!(fetched_room.metadata().archetype(), Some("living_room"));
        assert_eq!(fetched_room.children().len(), 1);
        assert_eq!(fetched_room.children()[0].rid().as_str(), "device-1");
        assert_eq!(fetched_room.children()[0].rtype(), "device");
        assert_eq!(fetched_room.services()[0].rid().as_str(), "gl-1");

        let fetched_zone = client
            .get_zone(&ResourceId::parse("zone-1").expect("id"))
            .await
            .expect("zone");
        assert_eq!(fetched_zone.id().as_str(), "zone-1");
        assert_eq!(fetched_zone.resource_type(), ResourceType::Zone);
        assert_eq!(fetched_zone.metadata().name(), "Kitchen zone");
        assert_eq!(fetched_zone.metadata().archetype(), Some("kitchen"));
        assert_eq!(fetched_zone.children()[0].rid().as_str(), "light-1");
        assert_eq!(fetched_zone.children()[0].rtype(), "light");
        assert_eq!(fetched_zone.services()[0].rid().as_str(), "gl-zone-1");

        let fetched_grouped = client
            .get_grouped_light(&ResourceId::parse("gl-1").expect("id"))
            .await
            .expect("grouped light");
        assert_eq!(fetched_grouped.id().as_str(), "gl-1");
        assert_eq!(fetched_grouped.resource_type(), ResourceType::GroupedLight);
        assert_eq!(fetched_grouped.owner().rid().as_str(), "room-1");
        assert_eq!(fetched_grouped.owner().rtype(), "room");
        assert!(fetched_grouped.on().on());
        assert_eq!(
            fetched_grouped.dimming().expect("dimming").brightness(),
            75.0
        );

        let error = client
            .get_room(&ResourceId::parse("room-missing").expect("id"))
            .await
            .expect_err("missing room");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("room room-missing was not found"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .get_room(&ResourceId::parse("room-wrong").expect("id"))
            .await
            .expect_err("wrong type room");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("unexpected resource type zone"));

        let error = client
            .get_zone(&ResourceId::parse("zone-missing").expect("id"))
            .await
            .expect_err("missing zone");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("zone zone-missing was not found"));

        let error = client
            .get_grouped_light(&ResourceId::parse("gl-missing").expect("id"))
            .await
            .expect_err("missing grouped light");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error
            .context()
            .contains("grouped light gl-missing was not found"));
        server.stop().await;
    });
}
