use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use libhue::state::{
    AlertAction, AlertState, ColorState, ColorTemperatureState, DeltaAction, DimmingDelta,
    DimmingState, DynamicsState, Effect, EffectsState, GradientMode, GradientPoint, GradientState,
    GroupedLightState, LightState, RecallAction, SceneRecall, Signal, SignalingState, XyColor,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, BridgeEndpoint, BridgeTrustConfig, ErrorCategory,
    GroupCreate, GroupUpdate, HueClient, HueClientOptions, HttpTimeouts, MAX_TRANSITION_DURATION_MS,
    ResourceId, ResourceType, RetryPolicy, SceneCreate, SmartSceneCreate, SmartSceneUpdate,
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
const MAX_BODY_BYTES: usize = 1024 * 1024;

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

fn ok_command(data: Vec<Value>) -> MockResponse {
    MockResponse::ok(
        serde_json::to_string(&json!({"errors": [], "data": data})).expect("command envelope"),
    )
}

fn ok_resources(data: Vec<Value>) -> MockResponse {
    MockResponse::ok(
        serde_json::to_string(&json!({"errors": [], "data": data})).expect("resource envelope"),
    )
}

fn target_identifier(rid: &str, rtype: &str) -> Value {
    json!({"rid": rid, "rtype": rtype})
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: String,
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
    async fn start<I, M, P>(routes: I) -> Self
    where
        I: IntoIterator<Item = (M, P, MockResponse)>,
        M: Into<String>,
        P: Into<String>,
    {
        let route_map: HashMap<String, MockResponse> = routes
            .into_iter()
            .map(|(method, path, response)| {
                (format!("{} {}", method.into(), path.into()), response)
            })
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
    let content_length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Ok(());
    }
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            break;
        }
        if body.len() + count > MAX_BODY_BYTES {
            return Ok(());
        }
        body.extend_from_slice(&scratch[..count]);
    }
    body.truncate(content_length);
    let body = String::from_utf8_lossy(&body).to_string();
    requests.lock().expect("requests lock").push(RecordedRequest {
        method: method.clone(),
        target: target.clone(),
        headers,
        body,
    });
    let response = routes
        .get(&format!("{method} {target}"))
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

fn full_light_state() -> LightState {
    let gradient = GradientState::new(vec![
        GradientPoint::new(ColorState::new(XyColor::new(0.2, 0.3).expect("xy"))),
        GradientPoint::new(ColorState::new(XyColor::new(0.4, 0.5).expect("xy"))),
    ])
    .expect("gradient")
    .with_mode(GradientMode::InterpolatedPalette);
    let dynamics = DynamicsState::new()
        .with_duration(400)
        .with_speed(0.5)
        .expect("dynamics");
    let signaling = SignalingState::new(Signal::OnOffColor)
        .with_duration(1000)
        .expect("duration")
        .with_colors(vec![ColorState::new(XyColor::new(0.6, 0.4).expect("xy"))])
        .expect("colors");
    LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(82.5).expect("dimming"))
        .with_color(ColorState::new(XyColor::new(0.31, 0.32).expect("xy")))
        .with_gradient(gradient)
        .with_effects(EffectsState::new(Effect::Sparkle))
        .with_alert(AlertState::new(AlertAction::Breathe))
        .with_dynamics(dynamics)
        .with_signaling(signaling)
}

#[test]
fn set_light_roundtrips_all_writable_fields_through_mock_bridge() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![(
            "PUT",
            "/clip/v2/resource/light/light-1",
            ok_command(vec![target_identifier("light-1", "light")]),
        )])
        .await;
        let client = client_for(&server);
        let id = ResourceId::parse("light-1").expect("id");
        let state = full_light_state();
        let expected = json!({
            "on": {"on": true},
            "dimming": {"brightness": 82.5},
            "color": {"xy": {"x": 0.31, "y": 0.32}},
            "gradient": {
                "points": [
                    {"color": {"xy": {"x": 0.2, "y": 0.3}}},
                    {"color": {"xy": {"x": 0.4, "y": 0.5}}}
                ],
                "mode": "interpolated_palette"
            },
            "effects": {"effect": "sparkle"},
            "alert": {"action": "breathe"},
            "dynamics": {"duration": 400, "speed": 0.5},
            "signaling": {
                "signal": "on_off_color",
                "duration": 1000,
                "color": [{"xy": {"x": 0.6, "y": 0.4}}]
            }
        });
        let result = client.set_light(&id, &state).await.expect("set light");
        assert_eq!(result.resource_id().as_str(), "light-1");
        assert_eq!(result.resource_type(), ResourceType::Light);
        assert_eq!(result.state(), &state);
        let second = client.set_light(&id, &state).await.expect("repeat set light");
        assert_eq!(second.state(), &state);
        assert_eq!(second.into_state(), state);
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "PUT");
            assert_eq!(request.target, "/clip/v2/resource/light/light-1");
            assert_eq!(request.header("hue-application-key"), Some(APP_KEY));
            assert_eq!(request.header("content-type"), Some("application/json"));
            let body: Value = serde_json::from_str(&request.body).expect("request body");
            assert_eq!(body, expected);
        }
        assert_eq!(requests[0].body, requests[1].body);
        server.stop().await;
    });
}

#[test]
fn set_group_targets_grouped_light_with_only_grouped_fields() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![(
            "PUT",
            "/clip/v2/resource/grouped_light/gl-1",
            ok_command(vec![target_identifier("gl-1", "grouped_light")]),
        )])
        .await;
        let client = client_for(&server);
        let id = ResourceId::parse("gl-1").expect("id");
        let lighting = GroupedLightState::new()
            .with_on(true)
            .with_dimming(DimmingState::new(55.0).expect("dimming"))
            .with_color(ColorState::new(XyColor::new(0.4, 0.5).expect("xy")))
            .with_alert(AlertState::new(AlertAction::Breathe))
            .with_dynamics(DynamicsState::new().with_duration(300))
            .with_signaling(SignalingState::new(Signal::OnOff));
        let deltas = GroupedLightState::new()
            .with_dimming_delta(
                DimmingDelta::new(DeltaAction::Down)
                    .with_brightness_delta(15.0)
                    .expect("delta"),
            )
            .with_color_temperature(ColorTemperatureState::new(300).expect("mirek"));
        let first = client.set_group(&id, &lighting).await.expect("set group");
        assert_eq!(first.resource_id().as_str(), "gl-1");
        assert_eq!(first.resource_type(), ResourceType::GroupedLight);
        assert_eq!(first.state(), &lighting);
        let second = client.set_group(&id, &deltas).await.expect("set group delta");
        assert_eq!(second.state(), &deltas);
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        let first_body: Value = serde_json::from_str(&requests[0].body).expect("first body");
        assert_eq!(
            first_body,
            json!({
                "on": {"on": true},
                "dimming": {"brightness": 55.0},
                "color": {"xy": {"x": 0.4, "y": 0.5}},
                "alert": {"action": "breathe"},
                "dynamics": {"duration": 300},
                "signaling": {"signal": "on_off"}
            })
        );
        let second_body: Value = serde_json::from_str(&requests[1].body).expect("second body");
        assert_eq!(
            second_body,
            json!({
                "dimming_delta": {"action": "down", "brightness_delta": 15.0},
                "color_temperature": {"mirek": 300}
            })
        );
        for request in &requests {
            assert_eq!(request.method, "PUT");
            assert_eq!(request.target, "/clip/v2/resource/grouped_light/gl-1");
            assert_eq!(request.header("content-type"), Some("application/json"));
        }
        server.stop().await;
    });
}

#[test]
fn recall_scene_sends_recall_payload_and_returns_accepted_state() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![(
            "PUT",
            "/clip/v2/resource/scene/scene-1",
            ok_command(vec![target_identifier("scene-1", "scene")]),
        )])
        .await;
        let client = client_for(&server);
        let id = ResourceId::parse("scene-1").expect("id");
        let recall = SceneRecall::new(RecallAction::Active)
            .with_duration(400)
            .with_dimming(DimmingState::new(70.0).expect("dimming"));
        let result = client
            .recall_scene(&id, &recall)
            .await
            .expect("recall scene");
        assert_eq!(result.resource_id().as_str(), "scene-1");
        assert_eq!(result.resource_type(), ResourceType::Scene);
        assert_eq!(result.state(), &recall);
        let dynamic = SceneRecall::new(RecallAction::DynamicPalette);
        client
            .recall_scene(&id, &dynamic)
            .await
            .expect("dynamic recall");
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        let first_body: Value = serde_json::from_str(&requests[0].body).expect("first body");
        assert_eq!(
            first_body,
            json!({
                "recall": {
                    "action": "active",
                    "duration": 400,
                    "dimming": {"brightness": 70.0}
                }
            })
        );
        let second_body: Value = serde_json::from_str(&requests[1].body).expect("second body");
        assert_eq!(
            second_body,
            json!({"recall": {"action": "dynamic_palette"}})
        );
        for request in &requests {
            assert_eq!(request.method, "PUT");
            assert_eq!(request.target, "/clip/v2/resource/scene/scene-1");
            assert_eq!(request.header("hue-application-key"), Some(APP_KEY));
            assert_eq!(request.header("content-type"), Some("application/json"));
        }
        server.stop().await;
    });
}

#[test]
fn malformed_states_cause_no_http_request() {
    runtime().block_on(async {
        let server = MockBridge::start(Vec::<(String, String, MockResponse)>::new()).await;
        let client = client_for(&server);
        let light_id = ResourceId::parse("light-1").expect("light id");
        let group_id = ResourceId::parse("gl-1").expect("group id");
        let scene_id = ResourceId::parse("scene-1").expect("scene id");
        let out_of_range: LightState =
            serde_json::from_str(r#"{"dimming":{"brightness":150.0}}"#).expect("state");
        let mutually_exclusive: LightState = serde_json::from_str(
            r#"{"color":{"xy":{"x":0.2,"y":0.3}},"color_temperature":{"mirek":300}}"#,
        )
        .expect("state");
        let bad_mirek: LightState =
            serde_json::from_str(r#"{"color_temperature":{"mirek":600}}"#).expect("state");
        let empty_gradient: LightState =
            serde_json::from_str(r#"{"gradient":{"points":[]}}"#).expect("state");
        let bad_group: GroupedLightState =
            serde_json::from_str(r#"{"dynamics":{"speed":0.5}}"#).expect("state");
        let bad_recall: SceneRecall =
            serde_json::from_str(r#"{"action":"active","dimming":{"brightness":-1.0}}"#)
                .expect("recall");
        let cases = vec![
            client
                .set_light(&light_id, &LightState::new())
                .await
                .expect_err("empty light state")
                .category(),
            client
                .set_light(&light_id, &out_of_range)
                .await
                .expect_err("out of range brightness")
                .category(),
            client
                .set_light(&light_id, &mutually_exclusive)
                .await
                .expect_err("mutually exclusive fields")
                .category(),
            client
                .set_light(&light_id, &bad_mirek)
                .await
                .expect_err("bad mirek")
                .category(),
            client
                .set_light(&light_id, &empty_gradient)
                .await
                .expect_err("empty gradient")
                .category(),
            client
                .set_group(&group_id, &GroupedLightState::new())
                .await
                .expect_err("empty group state")
                .category(),
            client
                .set_group(&group_id, &bad_group)
                .await
                .expect_err("group dynamics speed")
                .category(),
            client
                .recall_scene(&scene_id, &bad_recall)
                .await
                .expect_err("bad recall dimming")
                .category(),
            client
                .set_light(
                    &light_id,
                    &LightState::new().with_dynamics(
                        DynamicsState::new().with_duration(MAX_TRANSITION_DURATION_MS + 1),
                    ),
                )
                .await
                .expect_err("over-cap light dynamics")
                .category(),
            client
                .set_group(
                    &group_id,
                    &GroupedLightState::new().with_dynamics(
                        DynamicsState::new().with_duration(MAX_TRANSITION_DURATION_MS + 1),
                    ),
                )
                .await
                .expect_err("over-cap grouped light dynamics")
                .category(),
            client
                .recall_scene(
                    &scene_id,
                    &SceneRecall::new(RecallAction::Active)
                        .with_duration(MAX_TRANSITION_DURATION_MS + 1),
                )
                .await
                .expect_err("over-cap scene recall")
                .category(),
        ];
        for (index, category) in cases.into_iter().enumerate() {
            assert_eq!(category, ErrorCategory::Validation, "case {index}");
        }
        assert!(server.requests().is_empty());
        server.stop().await;
    });
}

#[test]
fn transition_duration_cap_accepts_maximum_and_rejects_above_before_request() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "PUT",
                "/clip/v2/resource/light/light-max",
                ok_command(vec![target_identifier("light-max", "light")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/grouped_light/gl-max",
                ok_command(vec![target_identifier("gl-max", "grouped_light")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/scene/scene-max",
                ok_command(vec![target_identifier("scene-max", "scene")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let light_id = ResourceId::parse("light-max").expect("light id");
        let group_id = ResourceId::parse("gl-max").expect("group id");
        let scene_id = ResourceId::parse("scene-max").expect("scene id");
        let max_light = LightState::new()
            .with_dynamics(DynamicsState::new().with_duration(MAX_TRANSITION_DURATION_MS));
        let max_group = GroupedLightState::new()
            .with_dynamics(DynamicsState::new().with_duration(MAX_TRANSITION_DURATION_MS));
        let max_recall = SceneRecall::new(RecallAction::DynamicPalette)
            .with_duration(MAX_TRANSITION_DURATION_MS);
        client
            .set_light(&light_id, &max_light)
            .await
            .expect("maximum light duration");
        client
            .set_group(&group_id, &max_group)
            .await
            .expect("maximum grouped light duration");
        client
            .recall_scene(&scene_id, &max_recall)
            .await
            .expect("maximum scene recall duration");
        assert_eq!(server.requests().len(), 3);

        let over = MAX_TRANSITION_DURATION_MS + 1;
        let over_light = LightState::new()
            .with_dynamics(DynamicsState::new().with_duration(over));
        let error = client
            .set_light(&light_id, &over_light)
            .await
            .expect_err("over-cap light duration");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("6000000"));
        let over_group = GroupedLightState::new()
            .with_dynamics(DynamicsState::new().with_duration(over));
        let error = client
            .set_group(&group_id, &over_group)
            .await
            .expect_err("over-cap grouped light duration");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("6000000"));
        let over_recall = SceneRecall::new(RecallAction::Active).with_duration(over);
        let error = client
            .recall_scene(&scene_id, &over_recall)
            .await
            .expect_err("over-cap scene recall duration");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("6000000"));
        assert_eq!(server.requests().len(), 3);
        server.stop().await;
    });
}

#[test]
fn bridge_errors_are_mapped_for_mutations() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "PUT",
                "/clip/v2/resource/light/light-http-404",
                MockResponse::status(404, error_body(404, "not found")),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-envelope-404",
                error_envelope(404, "resource missing"),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-envelope-400",
                error_envelope(400, "invalid state"),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-http-500",
                MockResponse::status(500, error_body(500, "server error")),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-malformed",
                MockResponse::ok("not json"),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-description-error",
                MockResponse::ok(
                    r#"{"errors":[{"description":"device (light) is unreachable"}],"data":[]}"#,
                ),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-empty-body",
                MockResponse::ok(""),
            ),
            (
                "PUT",
                "/clip/v2/resource/grouped_light/gl-advisory",
                MockResponse::ok(
                    r#"{"errors":[{"description":"group unreachable"}],"data":[]}"#,
                ),
            ),
            (
                "PUT",
                "/clip/v2/resource/scene/scene-advisory",
                MockResponse::ok(
                    r#"{"errors":[{"description":"scene unreachable"}],"data":[]}"#,
                ),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-unconfirmed",
                ok_command(vec![target_identifier("other-light", "light")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/light/light-empty-confirmation",
                ok_command(vec![]),
            ),
            (
                "PUT",
                "/clip/v2/resource/grouped_light/gl-missing",
                MockResponse::status(404, error_body(404, "missing group")),
            ),
            (
                "PUT",
                "/clip/v2/resource/scene/scene-403",
                MockResponse::status(403, error_body(403, "forbidden")),
            ),
            (
                "PUT",
                "/clip/v2/resource/scene/scene-wrong-type",
                ok_command(vec![target_identifier("scene-wrong-type", "light")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let on_state = LightState::new().with_on(true);
        let group_state = GroupedLightState::new().with_on(true);
        let recall = SceneRecall::new(RecallAction::Active);

        let error = client
            .set_light(
                &ResourceId::parse("light-http-404").expect("id"),
                &on_state,
            )
            .await
            .expect_err("missing light");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("not found"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        for (id, description) in [
            ("light-envelope-404", "resource missing"),
            ("light-envelope-400", "invalid state"),
        ] {
            let error = client
                .set_light(&ResourceId::parse(id).expect("id"), &on_state)
                .await
                .expect_err("bridge envelope rejection");
            assert_eq!(error.category(), ErrorCategory::Rejected);
            assert_eq!(error.diagnostics(), &[description.to_owned()]);
            assert!(error.context().contains("rejected"));
            assert!(!format!("{error} {error:?}").contains(APP_KEY));
        }

        let error = client
            .set_light(
                &ResourceId::parse("light-http-500").expect("id"),
                &on_state,
            )
            .await
            .expect_err("http error");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(500));
        assert!(error.context().contains("HTTP 500"));
        assert_eq!(error.diagnostics(), &["server error".to_owned()]);
        let server_requests = server.requests();
        let http_500_calls = server_requests
            .iter()
            .filter(|request| request.target == "/clip/v2/resource/light/light-http-500")
            .count();
        assert_eq!(http_500_calls, 1);

        let error = client
            .set_light(
                &ResourceId::parse("light-malformed").expect("id"),
                &on_state,
            )
            .await
            .expect_err("malformed response");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(
            error
                .context()
                .contains("failed to decode light light-malformed response")
        );
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .set_light(
                &ResourceId::parse("light-description-error").expect("id"),
                &on_state,
            )
            .await
            .expect_err("description-only bridge error is rejected");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(
            error.diagnostics(),
            &["device (light) is unreachable".to_owned()]
        );
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .set_light(
                &ResourceId::parse("light-empty-body").expect("id"),
                &on_state,
            )
            .await
            .expect_err("empty response body");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(
            error
                .context()
                .contains("failed to decode light light-empty-body response")
        );

        for id in ["light-unconfirmed", "light-empty-confirmation"] {
            let error = client
                .set_light(&ResourceId::parse(id).expect("id"), &on_state)
                .await
                .expect_err("unconfirmed response");
            assert_eq!(error.category(), ErrorCategory::Protocol, "id {id}");
            assert!(
                error
                    .context()
                    .contains("command response did not confirm the target resource")
            );
        }

        let error = client
            .set_group(&ResourceId::parse("gl-missing").expect("id"), &group_state)
            .await
            .expect_err("missing group");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("grouped light gl-missing"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .set_group(&ResourceId::parse("gl-advisory").expect("id"), &group_state)
            .await
            .expect_err("group envelope rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(error.diagnostics(), &["group unreachable".to_owned()]);

        let error = client
            .recall_scene(&ResourceId::parse("scene-403").expect("id"), &recall)
            .await
            .expect_err("forbidden scene");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(403));
        assert!(error.context().contains("returned HTTP 403"));

        let error = client
            .recall_scene(
                &ResourceId::parse("scene-advisory").expect("id"),
                &recall,
            )
            .await
            .expect_err("scene envelope rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(error.diagnostics(), &["scene unreachable".to_owned()]);

        let error = client
            .recall_scene(
                &ResourceId::parse("scene-wrong-type").expect("id"),
                &recall,
            )
            .await
            .expect_err("wrong confirmation type");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(
            error
                .context()
                .contains("command response did not confirm the target resource")
        );
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn mutation_errors_redact_application_key() {
    runtime().block_on(async {
        let secret_id = ResourceId::parse(APP_KEY).expect("secret-shaped id");
        let server = MockBridge::start(vec![
            (
                "PUT".to_owned(),
                format!("/clip/v2/resource/light/{APP_KEY}"),
                MockResponse::status(404, error_body(404, APP_KEY)),
            ),
            (
                "PUT".to_owned(),
                format!("/clip/v2/resource/scene/{APP_KEY}"),
                ok_command(vec![target_identifier("other-scene", "scene")]),
            ),
            (
                "PUT".to_owned(),
                format!("/clip/v2/resource/grouped_light/{APP_KEY}"),
                MockResponse::ok("not json"),
            ),
            (
                "PUT".to_owned(),
                "/clip/v2/resource/light/light-desc".to_owned(),
                MockResponse::ok(
                    serde_json::to_string(&json!({
                        "errors": [{"description": APP_KEY}],
                        "data": []
                    }))
                    .expect("description error body"),
                ),
            ),
        ])
        .await;
        let client = client_for(&server);
        let on_state = LightState::new().with_on(true);
        let error = client
            .set_light(&secret_id, &on_state)
            .await
            .expect_err("missing secret-shaped light");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert!(error.context().contains("[REDACTED]"));

        let recall = SceneRecall::new(RecallAction::Active);
        let error = client
            .recall_scene(&secret_id, &recall)
            .await
            .expect_err("unconfirmed secret-shaped scene");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert!(error.context().contains("[REDACTED]"));

        let error = client
            .set_group(&secret_id, &GroupedLightState::new().with_on(true))
            .await
            .expect_err("malformed secret-shaped grouped light");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert!(error.context().contains("[REDACTED]"));

        let error = client
            .set_light(
                &ResourceId::parse("light-desc").expect("id"),
                &on_state,
            )
            .await
            .expect_err("description-only secret error is rejected");
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
        server.stop().await;
    });
}


fn smart_scene_create_request() -> SmartSceneCreate {
    serde_json::from_value(json!({
        "metadata": {"name": "Ramp"},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 0, "second": 0}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 600000,
        "recall": {"action": "activate"}
    }))
    .expect("smart scene create request")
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

fn behavior_script_json(id: &str, schema: Value) -> Value {
    json!({
        "id": id,
        "type": "behavior_script",
        "configuration_schema": schema
    })
}

fn behavior_instance_json(id: &str, script_id: &str) -> Value {
    json!({
        "id": id,
        "type": "behavior_instance",
        "script_id": script_id,
        "enabled": true,
        "configuration": {}
    })
}

fn behavior_create_request(configuration: Value) -> BehaviorInstanceCreate {
    serde_json::from_value(json!({
        "script_id": "script-1",
        "enabled": true,
        "configuration": configuration
    }))
    .expect("behavior instance create request")
}

fn behavior_update_request(body: Value) -> BehaviorInstanceUpdate {
    serde_json::from_value(body).expect("behavior instance update request")
}

fn configuration_schema() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": {"type": "string", "enum": ["wakeup", "sleep"]},
            "minutes": {"type": "integer"},
            "enabled": {"type": "boolean"},
            "points": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["x"],
                    "properties": {"x": {"type": "number"}}
                }
            }
        },
        "additionalProperties": false
    })
}

#[test]
fn smart_scene_crud_methods_send_bodies_and_confirm_identifiers() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "POST",
                "/clip/v2/resource/smart_scene",
                ok_command(vec![target_identifier("smart-new", "smart_scene")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/smart_scene/smart-1",
                ok_command(vec![target_identifier("smart-1", "smart_scene")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/smart_scene/smart-1",
                ok_command(vec![target_identifier("smart-1", "smart_scene")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let create = smart_scene_create_request();
        let created = client
            .create_smart_scene(&create)
            .await
            .expect("create smart scene");
        assert_eq!(created.as_str(), "smart-new");
        let id = ResourceId::parse("smart-1").expect("smart scene id");
        let update: SmartSceneUpdate =
            serde_json::from_value(json!({"transition_duration": 420000})).expect("update");
        client
            .update_smart_scene(&id, &update)
            .await
            .expect("update smart scene");
        client
            .delete_smart_scene(&id)
            .await
            .expect("delete smart scene");

        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target, "/clip/v2/resource/smart_scene");
        let created_body: Value =
            serde_json::from_str(&requests[0].body).expect("create smart scene body");
        assert_eq!(created_body["metadata"]["name"], "Ramp");
        assert_eq!(created_body["group"]["rtype"], "room");
        assert_eq!(created_body["week_timeslots"][0]["recurrence"][0], "monday");
        assert_eq!(created_body["transition_duration"], 600000);
        assert_eq!(created_body["recall"]["action"], "activate");
        assert!(created_body.get("state").is_none());
        assert_eq!(requests[1].method, "PUT");
        assert_eq!(requests[1].target, "/clip/v2/resource/smart_scene/smart-1");
        let update_body: Value =
            serde_json::from_str(&requests[1].body).expect("update smart scene body");
        assert_eq!(update_body, json!({"transition_duration": 420000}));
        assert_eq!(requests[2].method, "DELETE");
        assert_eq!(requests[2].target, "/clip/v2/resource/smart_scene/smart-1");
        assert!(requests[2].body.is_empty());
        server.stop().await;
    });
}

#[test]
fn scene_crud_methods_validate_before_request_and_confirm_identifier() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "POST",
                "/clip/v2/resource/scene",
                ok_command(vec![target_identifier("scene-new", "scene")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/scene/scene-1",
                ok_command(vec![target_identifier("scene-1", "scene")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/scene/unconfirmed",
                ok_command(vec![target_identifier("unconfirmed", "light")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let create = scene_create_request();
        let created = client.create_scene(&create).await.expect("create scene");
        assert_eq!(created.as_str(), "scene-new");
        let id = ResourceId::parse("scene-1").expect("scene id");
        client.delete_scene(&id).await.expect("delete scene");

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target, "/clip/v2/resource/scene");
        let body: Value = serde_json::from_str(&requests[0].body).expect("scene create body");
        assert_eq!(body["metadata"]["name"], "Evening");
        assert_eq!(body["group"]["rtype"], "room");
        assert_eq!(body["actions"][0]["target"]["rtype"], "light");
        assert_eq!(body["actions"][0]["action"]["on"]["on"], true);
        assert_eq!(body["actions"][0]["action"]["dimming"]["brightness"], 40.0);
        assert_eq!(body["speed"], 0.5);
        assert_eq!(body["auto_dynamic"], false);
        assert_eq!(requests[1].method, "DELETE");
        assert_eq!(requests[1].target, "/clip/v2/resource/scene/scene-1");

        let invalid_cases = vec![
            json!({
                "metadata": {"name": ""},
                "group": {"rid": "room-1", "rtype": "room"},
                "actions": []
            }),
            json!({
                "metadata": {"name": "Bad group"},
                "group": {"rid": "room-1", "rtype": "light"},
                "actions": []
            }),
            json!({
                "metadata": {"name": "Empty action"},
                "group": {"rid": "room-1", "rtype": "room"},
                "actions": [{"target": {"rid": "light-1", "rtype": "light"}, "action": {}}]
            }),
            json!({
                "metadata": {"name": "Bad speed"},
                "group": {"rid": "room-1", "rtype": "room"},
                "actions": [],
                "speed": 2.0
            }),
        ];
        for value in invalid_cases {
            let request: SceneCreate =
                serde_json::from_value(value).expect("decode invalid scene");
            let error = client
                .create_scene(&request)
                .await
                .expect_err("invalid scene create");
            assert_eq!(error.category(), ErrorCategory::Validation);
        }
        assert_eq!(server.requests().len(), 2);

        let error = client
            .delete_scene(&ResourceId::parse("unconfirmed").expect("id"))
            .await
            .expect_err("unconfirmed scene delete");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error
            .context()
            .contains("did not confirm the target resource"));
        assert_eq!(server.requests().len(), 3);
        server.stop().await;
    });
}

#[test]
fn behavior_instance_writes_validate_configuration_strictly_when_schema_usable() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "GET",
                "/clip/v2/resource/behavior_script/script-1",
                ok_resources(vec![behavior_script_json("script-1", configuration_schema())]),
            ),
            (
                "GET",
                "/clip/v2/resource/behavior_script/script-unsupported",
                ok_resources(vec![behavior_script_json(
                    "script-unsupported",
                    json!({"type": "object", "properties": {"x": {"oneOf": []}}}),
                )]),
            ),
            (
                "GET",
                "/clip/v2/resource/behavior_script/script-no-schema",
                ok_resources(vec![json!({"id": "script-no-schema", "type": "behavior_script"})]),
            ),
            (
                "POST",
                "/clip/v2/resource/behavior_instance",
                ok_command(vec![target_identifier("behavior-new", "behavior_instance")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let valid = behavior_create_request(json!({
            "name": "wakeup",
            "minutes": 20,
            "enabled": true,
            "points": [{"x": 1.5}]
        }));
        let created = client
            .create_behavior_instance(&valid)
            .await
            .expect("create behavior instance");
        assert_eq!(created.as_str(), "behavior-new");
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/clip/v2/resource/behavior_script/script-1");
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].target, "/clip/v2/resource/behavior_instance");
        let body: Value = serde_json::from_str(&requests[1].body).expect("behavior create body");
        assert_eq!(body["script_id"], "script-1");
        assert_eq!(body["enabled"], true);
        assert_eq!(body["configuration"]["name"], "wakeup");
        assert_eq!(body["configuration"]["points"][0]["x"], 1.5);
        assert!(body.get("metadata").is_none());

        let invalid = behavior_create_request(json!({
            "name": "invalid",
            "minutes": "20",
            "enabled": true,
            "extra": true
        }));
        let error = client
            .create_behavior_instance(&invalid)
            .await
            .expect_err("invalid behavior configuration");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("configuration.name"));
        assert!(error.context().contains("configuration.minutes"));
        assert!(error.context().contains("configuration.extra"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].method, "GET");
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.method == "POST")
                .count(),
            1
        );

        let missing_script: BehaviorInstanceCreate = serde_json::from_value(json!({
            "script_id": "script-missing",
            "enabled": true,
            "configuration": {"name": "anything"}
        }))
        .expect("missing script request");
        let created = client
            .create_behavior_instance(&missing_script)
            .await
            .expect("missing script falls back to bridge validation");
        assert_eq!(created.as_str(), "behavior-new");
        let requests = server.requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(
            requests[3].target,
            "/clip/v2/resource/behavior_script/script-missing"
        );
        assert_eq!(requests[4].method, "POST");

        let unsupported: BehaviorInstanceCreate = serde_json::from_value(json!({
            "script_id": "script-unsupported",
            "enabled": true,
            "configuration": {"anything": 1}
        }))
        .expect("unsupported schema request");
        let created = client
            .create_behavior_instance(&unsupported)
            .await
            .expect("unsupported schema falls back to bridge validation");
        assert_eq!(created.as_str(), "behavior-new");
        assert_eq!(server.requests().len(), 7);

        let no_schema: BehaviorInstanceCreate = serde_json::from_value(json!({
            "script_id": "script-no-schema",
            "enabled": true,
            "configuration": {"anything": 1}
        }))
        .expect("missing schema request");
        let created = client
            .create_behavior_instance(&no_schema)
            .await
            .expect("missing schema falls back to bridge validation");
        assert_eq!(created.as_str(), "behavior-new");
        assert_eq!(server.requests().len(), 9);
        server.stop().await;
    });
}

#[test]
fn behavior_instance_updates_validate_configuration_and_allow_partial_updates() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "GET",
                "/clip/v2/resource/behavior_instance/instance-1",
                ok_resources(vec![behavior_instance_json("instance-1", "script-1")]),
            ),
            (
                "GET",
                "/clip/v2/resource/behavior_script/script-1",
                ok_resources(vec![behavior_script_json("script-1", configuration_schema())]),
            ),
            (
                "PUT",
                "/clip/v2/resource/behavior_instance/instance-1",
                ok_command(vec![target_identifier("instance-1", "behavior_instance")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/behavior_instance/instance-missing",
                ok_command(vec![target_identifier("instance-missing", "behavior_instance")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/behavior_instance/instance-1",
                ok_command(vec![target_identifier("instance-1", "behavior_instance")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let id = ResourceId::parse("instance-1").expect("instance id");
        let valid_update = behavior_update_request(json!({
            "configuration": {
                "name": "sleep",
                "minutes": 10,
                "enabled": false,
                "points": [{"x": 1.0}]
            }
        }));
        client
            .update_behavior_instance(&id, &valid_update)
            .await
            .expect("valid behavior update");
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].target, "/clip/v2/resource/behavior_instance/instance-1");
        assert_eq!(requests[1].target, "/clip/v2/resource/behavior_script/script-1");
        assert_eq!(requests[2].method, "PUT");
        let body: Value = serde_json::from_str(&requests[2].body).expect("update body");
        assert_eq!(body["configuration"]["name"], "sleep");
        assert!(body.get("enabled").is_none());

        let invalid_update = behavior_update_request(json!({
            "configuration": {"minutes": "ten", "extra": true}
        }));
        let error = client
            .update_behavior_instance(&id, &invalid_update)
            .await
            .expect_err("invalid behavior update");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("configuration.name is required"));
        assert!(error.context().contains("configuration.minutes"));
        assert!(error.context().contains("configuration.extra"));
        let requests = server.requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[3].method, "GET");
        assert_eq!(requests[4].method, "GET");
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.method == "PUT")
                .count(),
            1
        );

        let enabled_update = behavior_update_request(json!({"enabled": false}));
        client
            .update_behavior_instance(&id, &enabled_update)
            .await
            .expect("enabled-only update");
        let requests = server.requests();
        assert_eq!(requests.len(), 6);
        assert_eq!(requests[5].method, "PUT");
        let body: Value = serde_json::from_str(&requests[5].body).expect("enabled update body");
        assert_eq!(body, json!({"enabled": false}));

        let empty_update = behavior_update_request(json!({}));
        let error = client
            .update_behavior_instance(&id, &empty_update)
            .await
            .expect_err("empty behavior update");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert_eq!(server.requests().len(), 6);

        client
            .delete_behavior_instance(&id)
            .await
            .expect("delete behavior instance");
        let requests = server.requests();
        assert_eq!(requests.len(), 7);
        assert_eq!(requests[6].method, "DELETE");
        assert_eq!(
            requests[6].target,
            "/clip/v2/resource/behavior_instance/instance-1"
        );

        let missing_id = ResourceId::parse("instance-missing").expect("id");
        let fallback_update = behavior_update_request(json!({
            "configuration": {"name": "anything"}
        }));
        client
            .update_behavior_instance(&missing_id, &fallback_update)
            .await
            .expect("missing instance falls back to bridge validation");
        let requests = server.requests();
        assert_eq!(requests.len(), 9);
        assert_eq!(requests[7].method, "GET");
        assert_eq!(
            requests[7].target,
            "/clip/v2/resource/behavior_instance/instance-missing"
        );
        assert_eq!(requests[8].method, "PUT");
        server.stop().await;
    });
}

#[test]
fn scheduling_command_envelope_rejections_and_confirmations() {
    runtime().block_on(async {
        let rejection = MockResponse::ok(
            serde_json::to_string(&json!({
                "errors": [
                    {"description": "bad schedule", "type": 400},
                    {"description": APP_KEY, "type": 400}
                ],
                "data": []
            }))
            .expect("rejection envelope"),
        );
        let server = MockBridge::start(vec![
            (
                "POST",
                "/clip/v2/resource/smart_scene",
                rejection.clone(),
            ),
            (
                "PUT",
                "/clip/v2/resource/smart_scene/smart-1",
                ok_command(vec![target_identifier("other", "smart_scene")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/smart_scene/smart-1",
                ok_command(vec![]),
            ),
            (
                "POST",
                "/clip/v2/resource/behavior_instance",
                MockResponse::ok(
                    serde_json::to_string(&json!({
                        "errors": [{"description": APP_KEY, "type": 400}],
                        "data": []
                    }))
                    .expect("rejection envelope"),
                ),
            ),
            (
                "DELETE",
                "/clip/v2/resource/behavior_instance/instance-1",
                ok_command(vec![target_identifier("instance-1", "light")]),
            ),
            (
                "POST",
                "/clip/v2/resource/scene",
                ok_command(vec![target_identifier("scene-new", "light")]),
            ),
        ])
        .await;
        let client = client_for(&server);

        let create = smart_scene_create_request();
        let error = client
            .create_smart_scene(&create)
            .await
            .expect_err("smart scene rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(
            error.diagnostics(),
            &["bad schedule".to_owned(), "[REDACTED]".to_owned()]
        );
        assert!(error
            .context()
            .contains("smart scene create command was rejected by the bridge"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let id = ResourceId::parse("smart-1").expect("smart scene id");
        let update: SmartSceneUpdate =
            serde_json::from_value(json!({"transition_duration": 1000})).expect("update");
        let error = client
            .update_smart_scene(&id, &update)
            .await
            .expect_err("unconfirmed smart scene update");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error
            .context()
            .contains("did not confirm the target resource"));
        let error = client
            .delete_smart_scene(&id)
            .await
            .expect_err("unconfirmed smart scene delete");
        assert_eq!(error.category(), ErrorCategory::Protocol);

        let behavior_create = behavior_create_request(json!({"name": "wakeup"}));
        let error = client
            .create_behavior_instance(&behavior_create)
            .await
            .expect_err("behavior instance rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let instance_id = ResourceId::parse("instance-1").expect("instance id");
        let error = client
            .delete_behavior_instance(&instance_id)
            .await
            .expect_err("wrong behavior instance type");
        assert_eq!(error.category(), ErrorCategory::Protocol);

        let scene_create = scene_create_request();
        let error = client
            .create_scene(&scene_create)
            .await
            .expect_err("wrong scene create type");
        assert_eq!(error.category(), ErrorCategory::Protocol);

        let requests = server.requests();
        assert_eq!(requests.len(), 7);
        assert_eq!(
            requests[3].target,
            "/clip/v2/resource/behavior_script/script-1"
        );
        assert_eq!(requests[4].method, "POST");
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.target == "/clip/v2/resource/behavior_instance")
                .count(),
            1
        );
        server.stop().await;
    });
}

#[test]
fn scheduling_command_http_errors_preserve_redaction_and_diagnostics() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "POST",
                "/clip/v2/resource/scene",
                MockResponse::status(401, error_body(401, APP_KEY)),
            ),
            (
                "DELETE",
                "/clip/v2/resource/scene/scene-1",
                MockResponse::status(500, error_body(500, "server failure")),
            ),
        ])
        .await;
        let client = client_for(&server);
        let create = scene_create_request();
        let error = client
            .create_scene(&create)
            .await
            .expect_err("scene create HTTP error");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(401));
        assert_eq!(error.diagnostics(), &["[REDACTED]".to_owned()]);
        assert!(error.context().contains("POST /clip/v2/resource/scene returned HTTP 401"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let id = ResourceId::parse("scene-1").expect("scene id");
        let error = client
            .delete_scene(&id)
            .await
            .expect_err("scene delete HTTP error");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(500));
        assert_eq!(error.diagnostics(), &["server failure".to_owned()]);

        let missing = ResourceId::parse("missing").expect("id");
        let error = client
            .delete_scene(&missing)
            .await
            .expect_err("missing scene delete");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert_eq!(server.requests().len(), 3);
        server.stop().await;
    });
}

fn room_create_request() -> GroupCreate {
    serde_json::from_value(json!({
        "metadata": {
            "name": "Living",
            "archetype": "living_room",
            "appdata": "app-data",
            "image": {"rid": "image-1", "rtype": "public_image"}
        },
        "children": [{"rid": "device-1", "rtype": "device"}]
    }))
    .expect("room create request")
}

fn zone_create_request() -> GroupCreate {
    serde_json::from_value(json!({
        "metadata": {"name": "Kitchen lights", "archetype": "kitchen"},
        "children": [{"rid": "light-1", "rtype": "light"}]
    }))
    .expect("zone create request")
}

#[test]
fn room_and_zone_lifecycle_methods_send_bodies_and_confirm_identifiers() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "POST",
                "/clip/v2/resource/room",
                ok_command(vec![target_identifier("room-new", "room")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/room/room-1",
                ok_command(vec![target_identifier("room-1", "room")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/room/room-1",
                ok_command(vec![target_identifier("room-1", "room")]),
            ),
            (
                "POST",
                "/clip/v2/resource/zone",
                ok_command(vec![target_identifier("zone-new", "zone")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/zone/zone-1",
                ok_command(vec![target_identifier("zone-1", "zone")]),
            ),
            (
                "DELETE",
                "/clip/v2/resource/zone/zone-1",
                ok_command(vec![target_identifier("zone-1", "zone")]),
            ),
        ])
        .await;
        let client = client_for(&server);
        let created_room = client
            .create_room(&room_create_request())
            .await
            .expect("create room");
        assert_eq!(created_room.as_str(), "room-new");
        let room_id = ResourceId::parse("room-1").expect("room id");
        let metadata_update: GroupUpdate =
            serde_json::from_value(json!({"metadata": {"name": "Renamed"}}))
                .expect("room metadata update");
        client
            .update_room(&room_id, &metadata_update)
            .await
            .expect("update room metadata");
        let children_update: GroupUpdate = serde_json::from_value(json!({
            "children": [{"rid": "device-1", "rtype": "device"}]
        }))
        .expect("room children update");
        client
            .update_room(&room_id, &children_update)
            .await
            .expect("update room children");
        client.delete_room(&room_id).await.expect("delete room");

        let created_zone = client
            .create_zone(&zone_create_request())
            .await
            .expect("create zone");
        assert_eq!(created_zone.as_str(), "zone-new");
        let zone_id = ResourceId::parse("zone-1").expect("zone id");
        let zone_update: GroupUpdate =
            serde_json::from_value(json!({"children": []})).expect("zone children update");
        client
            .update_zone(&zone_id, &zone_update)
            .await
            .expect("update zone children");
        client.delete_zone(&zone_id).await.expect("delete zone");

        let requests = server.requests();
        assert_eq!(requests.len(), 7);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target, "/clip/v2/resource/room");
        let room_body: Value =
            serde_json::from_str(&requests[0].body).expect("room create body");
        assert_eq!(room_body["metadata"]["name"], "Living");
        assert_eq!(room_body["metadata"]["archetype"], "living_room");
        assert_eq!(room_body["metadata"]["appdata"], "app-data");
        assert_eq!(room_body["metadata"]["image"]["rid"], "image-1");
        assert_eq!(room_body["children"][0]["rid"], "device-1");
        assert_eq!(room_body["children"][0]["rtype"], "device");
        assert_eq!(requests[1].method, "PUT");
        assert_eq!(requests[1].target, "/clip/v2/resource/room/room-1");
        let metadata_body: Value =
            serde_json::from_str(&requests[1].body).expect("room metadata body");
        assert_eq!(metadata_body, json!({"metadata": {"name": "Renamed"}}));
        assert_eq!(requests[2].method, "PUT");
        assert_eq!(requests[2].target, "/clip/v2/resource/room/room-1");
        let children_body: Value =
            serde_json::from_str(&requests[2].body).expect("room children body");
        assert_eq!(
            children_body,
            json!({"children": [{"rid": "device-1", "rtype": "device"}]})
        );
        assert_eq!(requests[3].method, "DELETE");
        assert_eq!(requests[3].target, "/clip/v2/resource/room/room-1");
        assert!(requests[3].body.is_empty());
        assert_eq!(requests[4].method, "POST");
        assert_eq!(requests[4].target, "/clip/v2/resource/zone");
        let zone_body: Value = serde_json::from_str(&requests[4].body).expect("zone create body");
        assert_eq!(zone_body["metadata"]["name"], "Kitchen lights");
        assert_eq!(zone_body["metadata"]["archetype"], "kitchen");
        assert!(zone_body["metadata"].get("appdata").is_none());
        assert!(zone_body["metadata"].get("image").is_none());
        assert_eq!(zone_body["children"][0]["rid"], "light-1");
        assert_eq!(zone_body["children"][0]["rtype"], "light");
        assert_eq!(requests[5].method, "PUT");
        assert_eq!(requests[5].target, "/clip/v2/resource/zone/zone-1");
        let zone_update_body: Value =
            serde_json::from_str(&requests[5].body).expect("zone update body");
        assert_eq!(zone_update_body, json!({"children": []}));
        assert_eq!(requests[6].method, "DELETE");
        assert_eq!(requests[6].target, "/clip/v2/resource/zone/zone-1");
        assert!(requests[6].body.is_empty());
        server.stop().await;
    });
}

#[test]
fn room_and_zone_lifecycle_validation_errors_send_no_request() {
    runtime().block_on(async {
        let server = MockBridge::start(Vec::<(String, String, MockResponse)>::new()).await;
        let client = client_for(&server);

        let invalid_room_create: GroupCreate = serde_json::from_value(json!({
            "metadata": {"name": "Bad child", "archetype": "living_room"},
            "children": [{"rid": "light-1", "rtype": "light"}]
        }))
        .expect("decode invalid room create");
        let error = client
            .create_room(&invalid_room_create)
            .await
            .expect_err("room light child");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("device"));

        let missing_archetype: GroupCreate = serde_json::from_value(json!({
            "metadata": {"name": "No archetype"},
            "children": []
        }))
        .expect("decode missing archetype");
        let error = client
            .create_room(&missing_archetype)
            .await
            .expect_err("missing archetype");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("archetype"));

        let invalid_zone_create: GroupCreate = serde_json::from_value(json!({
            "metadata": {"name": "Bad child", "archetype": "kitchen"},
            "children": [{"rid": "device-1", "rtype": "device"}]
        }))
        .expect("decode invalid zone create");
        let error = client
            .create_zone(&invalid_zone_create)
            .await
            .expect_err("zone device child");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("light"));

        let empty_update = GroupUpdate::new();
        let room_id = ResourceId::parse("room-1").expect("room id");
        let error = client
            .update_room(&room_id, &empty_update)
            .await
            .expect_err("empty room update");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("at least one field"));

        let empty_metadata: GroupUpdate =
            serde_json::from_value(json!({"metadata": {}})).expect("empty metadata update");
        let error = client
            .update_room(&room_id, &empty_metadata)
            .await
            .expect_err("empty metadata update");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("at least one field"));

        let duplicate_zone_children: GroupUpdate = serde_json::from_value(json!({
            "children": [
                {"rid": "light-1", "rtype": "light"},
                {"rid": "light-1", "rtype": "light"}
            ]
        }))
        .expect("duplicate zone children");
        let zone_id = ResourceId::parse("zone-1").expect("zone id");
        let error = client
            .update_zone(&zone_id, &duplicate_zone_children)
            .await
            .expect_err("duplicate zone children");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert!(error.context().contains("duplicate"));

        assert!(serde_json::from_value::<GroupCreate>(json!({
            "metadata": {"name": "Bad archetype", "archetype": "ballroom"},
            "children": []
        }))
        .is_err());
        assert_eq!(server.requests().len(), 0);
        server.stop().await;
    });
}

#[test]
fn room_and_zone_lifecycle_bridge_errors_are_mapped() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            (
                "POST",
                "/clip/v2/resource/room",
                error_envelope(400, &format!("Invalid children {APP_KEY}")),
            ),
            (
                "PUT",
                "/clip/v2/resource/room/room-err",
                error_envelope(400, "Invalid children"),
            ),
            (
                "DELETE",
                "/clip/v2/resource/room/room-missing",
                MockResponse::status(404, error_body(404, "not found")),
            ),
            (
                "POST",
                "/clip/v2/resource/zone",
                ok_command(vec![target_identifier("zone-new", "room")]),
            ),
            (
                "PUT",
                "/clip/v2/resource/zone/zone-err",
                error_envelope(400, "device is not allowed"),
            ),
            (
                "DELETE",
                "/clip/v2/resource/zone/zone-unconfirmed",
                ok_command(vec![target_identifier("other", "zone")]),
            ),
        ])
        .await;
        let client = client_for(&server);

        let error = client
            .create_room(&room_create_request())
            .await
            .expect_err("room create rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(
            error.diagnostics(),
            &[format!("Invalid children [REDACTED]")]
        );
        assert!(error.context().contains("room create"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let metadata_update: GroupUpdate =
            serde_json::from_value(json!({"metadata": {"name": "Renamed"}}))
                .expect("metadata update");
        let error = client
            .update_room(
                &ResourceId::parse("room-err").expect("room id"),
                &metadata_update,
            )
            .await
            .expect_err("room update rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(error.diagnostics(), &["Invalid children".to_owned()]);
        assert!(error.context().contains("room room-err"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .delete_room(&ResourceId::parse("room-missing").expect("room id"))
            .await
            .expect_err("missing room delete");
        assert_eq!(error.category(), ErrorCategory::NotFound);
        assert!(error.context().contains("room room-missing was not found"));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));

        let error = client
            .create_zone(&zone_create_request())
            .await
            .expect_err("zone create unconfirmed");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(
            error
                .context()
                .contains("command response did not confirm the target resource")
        );

        let zone_update: GroupUpdate =
            serde_json::from_value(json!({"children": []})).expect("zone update");
        let error = client
            .update_zone(
                &ResourceId::parse("zone-err").expect("zone id"),
                &zone_update,
            )
            .await
            .expect_err("zone update rejection");
        assert_eq!(error.category(), ErrorCategory::Rejected);
        assert_eq!(error.diagnostics(), &["device is not allowed".to_owned()]);
        assert!(error.context().contains("zone zone-err"));

        let error = client
            .delete_zone(&ResourceId::parse("zone-unconfirmed").expect("zone id"))
            .await
            .expect_err("zone delete unconfirmed");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(
            error
                .context()
                .contains("command response did not confirm the target resource")
        );
        assert_eq!(server.requests().len(), 6);
        server.stop().await;
    });
}
