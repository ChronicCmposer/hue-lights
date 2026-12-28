use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use libhue::state::{
    AlertAction, AlertState, ColorState, ColorTemperatureState, DeltaAction, DimmingDelta,
    DimmingState, DynamicsState, Effect, EffectsState, GradientMode, GradientPoint, GradientState,
    GroupedLightState, LightState, RecallAction, SceneRecall, Signal, SignalingState, XyColor,
};
use libhue::{
    BridgeEndpoint, BridgeTrustConfig, ErrorCategory, HueClient, HueClientOptions, HttpTimeouts,
    MAX_TRANSITION_DURATION_MS, ResourceId, ResourceType, RetryPolicy,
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
