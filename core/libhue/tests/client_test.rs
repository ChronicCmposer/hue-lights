use std::sync::{Arc, Mutex};
use std::time::Duration;

use libhue::{
    BridgeEndpoint, BridgeFingerprint, BridgeTrustConfig, ErrorCategory, HttpTimeouts, HueClient,
    HueClientOptions, RetryPolicy, bridge_tls_config,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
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

fn trust_for(cert_der: &[u8], app_key: &str) -> BridgeTrustConfig {
    BridgeTrustConfig::from_strings(&cert_fingerprint(cert_der), app_key).expect("trust config")
}

fn fast_options() -> HueClientOptions {
    HueClientOptions::new(
        HttpTimeouts::new(
            Duration::from_millis(200),
            Duration::from_millis(200),
            Duration::from_millis(500),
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

#[derive(Clone, Debug)]
struct MockResponse {
    status: u16,
    body: String,
    delay: Duration,
    date: Option<String>,
}

impl MockResponse {
    fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            delay: Duration::ZERO,
            date: None,
        }
    }

    fn status(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            delay: Duration::ZERO,
            date: None,
        }
    }

    fn delayed(status: u16, body: impl Into<String>, delay: Duration) -> Self {
        Self {
            status,
            body: body.into(),
            delay,
            date: None,
        }
    }

    fn with_date(mut self, date: impl Into<String>) -> Self {
        self.date = Some(date.into());
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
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
fn server_acceptor(alpn_protocols: Vec<Vec<u8>>) -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certificate = CertificateDer::from(BRIDGE_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(BRIDGE_KEY_PKCS8_DER.to_vec()));
    let mut server_config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("server certificate");
    server_config.alpn_protocols = alpn_protocols;
    TlsAcceptor::from(Arc::new(server_config))
}

struct MockBridge {
    endpoint: BridgeEndpoint,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: Option<JoinHandle<()>>,
}

impl MockBridge {
    async fn start(responses: Vec<MockResponse>) -> Self {
        let acceptor = server_acceptor(vec![b"http/1.1".to_vec()]);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("local address").port();
        let endpoint = BridgeEndpoint::parse(&format!("127.0.0.1:{port}")).expect("endpoint");
        let responses = Arc::new(responses);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_server = requests.clone();
        let handle = tokio::spawn(async move {
            let mut index = 0_usize;
            loop {
                let (socket, _) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(_) => break,
                };
                let response = if responses.is_empty() {
                    MockResponse::ok("")
                } else {
                    responses[index.min(responses.len() - 1)].clone()
                };
                index = index.saturating_add(1);
                let _ = serve_connection(
                    socket,
                    acceptor.clone(),
                    response,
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

struct MockH2Bridge {
    endpoint: BridgeEndpoint,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: Option<JoinHandle<()>>,
}

impl MockH2Bridge {
    async fn start() -> Self {
        let acceptor = server_acceptor(vec![b"h2".to_vec()]);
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
                let _ = serve_h2_connection(
                    socket,
                    acceptor.clone(),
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

fn h2_io_error(error: h2::Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Other, error)
}

async fn serve_h2_connection(
    socket: TcpStream,
    acceptor: TlsAcceptor,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
) -> std::io::Result<()> {
    let tls = acceptor.accept(socket).await?;
    let mut connection = h2::server::handshake(tls).await.map_err(h2_io_error)?;
    while let Some(result) = connection.accept().await {
        let (request, mut respond) = result.map_err(h2_io_error)?;
        let method = request.method().to_string();
        let target = request.uri().path().to_owned();
        let headers = request
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value.to_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        requests.lock().expect("requests lock").push(RecordedRequest {
            method,
            target,
            headers,
            body: String::new(),
        });
        let response = http::Response::builder()
            .status(200)
            .body(())
            .expect("response");
        let mut stream = respond
            .send_response(response, false)
            .map_err(h2_io_error)?;
        stream
            .send_data(bytes::Bytes::from_static(b"{\"ok\":true}"), true)
            .map_err(h2_io_error)?;
    }
    Ok(())
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
}

async fn serve_connection(
    socket: TcpStream,
    acceptor: TlsAcceptor,
    response: MockResponse,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
) -> std::io::Result<()> {
    let mut tls = acceptor.accept(socket).await?;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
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
    let mut content_length = 0_usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if name == "content-length" {
                content_length = value.parse().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }
    let body_start = header_end + 4;
    let mut body_bytes = buffer[body_start..].to_vec();
    while body_bytes.len() < content_length {
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            break;
        }
        body_bytes.extend_from_slice(&scratch[..count]);
    }
    let body = String::from_utf8_lossy(&body_bytes[..body_bytes.len().min(content_length)])
        .to_string();
    requests.lock().expect("requests lock").push(RecordedRequest {
        method,
        target,
        headers,
        body,
    });
    if !response.delay.is_zero() {
        tokio::time::sleep(response.delay).await;
    }
    let date_header = response
        .date
        .as_deref()
        .map(|date| format!("Date: {date}\r\n"))
        .unwrap_or_default();
    let payload = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.status,
        reason(response.status),
        date_header,
        response.body.len(),
        response.body
    );
    tls.write_all(payload.as_bytes()).await?;
    tls.flush().await?;
    let _ = tls.shutdown().await;
    Ok(())
}

#[test]
fn tls_config_supports_http2_and_http1_alpn() {
    let fingerprint = BridgeFingerprint::parse(&cert_fingerprint(BRIDGE_CERT_DER)).expect("fp");
    let config = bridge_tls_config(&fingerprint).expect("tls config");
    assert_eq!(
        config.alpn_protocols,
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    );
}

#[test]
fn client_uses_http2_when_bridge_negotiates_h2() {
    runtime().block_on(async {
        let server = MockH2Bridge::start().await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let response = client.get("/clip/v2/resource").await.expect("response");
        assert_eq!(response.status(), 200);
        assert_eq!(response.body(), "{\"ok\":true}");
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/clip/v2/resource");
        assert_eq!(requests[0].header("hue-application-key"), Some(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn client_sends_app_key_header_and_returns_response_body() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![MockResponse::ok("{\"ok\":true}")]).await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        assert_eq!(client.endpoint(), &server.endpoint);
        let response = client.get("/clip/v2/resource").await.expect("response");
        assert_eq!(response.status(), 200);
        assert_eq!(response.body(), "{\"ok\":true}");
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/clip/v2/resource");
        assert_eq!(requests[0].header("hue-application-key"), Some(APP_KEY));
        let encoding = requests[0].header("accept-encoding").expect("accept-encoding");
        assert!(encoding.contains("gzip"));
        assert!(encoding.contains("br"));
        assert!(encoding.contains("deflate"));
        server.stop().await;
    });
}

#[test]
fn client_extracts_server_time_from_http_date_header() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            MockResponse::ok("{}"),
            MockResponse::ok("{}").with_date("Mon, 28 Dec 2026 00:00:00 GMT"),
            MockResponse::ok("{}").with_date("Mon, 28 Dec 2026 00:00:00 UTC"),
        ])
        .await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let response = client.get("/clip/v2/resource/bridge").await.expect("response");
        assert_eq!(response.server_time_ms(), None);
        assert_eq!(client.bridge_time_ms().await.expect("bridge time"), 1_798_416_000_000);
        let missing = client.bridge_time_ms().await.expect_err("missing date");
        assert_eq!(missing.category(), ErrorCategory::Protocol);
        assert!(missing.context().contains("Date header"));
        let invalid = client.bridge_time_ms().await.expect_err("invalid date");
        assert_eq!(invalid.category(), ErrorCategory::Protocol);
        server.stop().await;
    });
}

#[test]
fn client_rejects_certificate_with_other_fingerprint() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![MockResponse::ok("{}")]).await;
        for fingerprint in [
            cert_fingerprint(OTHER_CERT_DER),
            "0".repeat(64),
        ] {
            let trust = BridgeTrustConfig::from_strings(&fingerprint, APP_KEY).expect("trust");
            let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
                .expect("client");
            let error = client
                .get("/clip/v2/resource")
                .await
                .expect_err("untrusted certificate must be rejected");
            assert_eq!(error.category(), ErrorCategory::Tls);
            assert!(error.context().contains("fingerprint mismatch"));
            assert!(!error.to_string().contains(APP_KEY));
            assert!(server.requests().is_empty());
        }
        server.stop().await;
    });
}

#[test]
fn client_errors_and_debug_output_redact_application_key() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![MockResponse::status(
            500,
            format!("{{\"error\":\"{APP_KEY}\"}}"),
        )])
        .await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        assert!(!format!("{trust:?}").contains(APP_KEY));
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        assert!(!format!("{client:?}").contains(APP_KEY));
        let path = format!("clip/v2/{APP_KEY}");
        let error = client.get(&path).await.expect_err("HTTP 500");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(500));
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        assert!(rendered.contains("[REDACTED]"));
        assert_eq!(error.diagnostics(), &["{\"error\":\"[REDACTED]\"}".to_owned()]);
        server.stop().await;
    });
}

#[test]
fn client_maps_unauthorized_status_with_fallback_body_diagnostic() {
    runtime().block_on(async {
        let server =
            MockBridge::start(vec![MockResponse::status(401, "sensitive-body-value")]).await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let error = client
            .get("/clip/v2/resource")
            .await
            .expect_err("unauthorized");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(401));
        assert!(error.context().contains("HTTP 401"));
        assert!(!error.context().contains("sensitive-body-value"));
        assert_eq!(error.diagnostics(), &["sensitive-body-value".to_owned()]);
        server.stop().await;
    });
}

#[test]
fn client_parses_non_2xx_clip_error_body_into_redacted_diagnostics() {
    runtime().block_on(async {
        let body = format!(
            "{{\"errors\":[{{\"description\":\"first {APP_KEY}\",\"type\":400}},{{\"description\":\"second failure\",\"type\":400}}],\"data\":[]}}"
        );
        let server = MockBridge::start(vec![MockResponse::status(400, body)]).await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let error = client.get("/clip/v2/resource").await.expect_err("HTTP 400");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(400));
        assert!(error.context().contains("HTTP 400"));
        assert_eq!(
            error.diagnostics(),
            &[
                "first [REDACTED]".to_owned(),
                "second failure".to_owned()
            ]
        );
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn client_non_2xx_fallback_body_snippet_is_bounded_and_redacted() {
    runtime().block_on(async {
        let body = format!("start {APP_KEY} {}", "y".repeat(1000));
        let server = MockBridge::start(vec![MockResponse::status(400, body)]).await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let error = client.get("/clip/v2/resource").await.expect_err("HTTP 400");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = &diagnostics[0];
        assert!(diagnostic.chars().count() <= 256);
        assert!(diagnostic.ends_with("..."));
        assert!(diagnostic.contains("[REDACTED]"));
        assert!(!diagnostic.contains(APP_KEY));
        server.stop().await;

        let server =
            MockBridge::start(vec![MockResponse::status(400, "é".repeat(400))]).await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let error = client.get("/clip/v2/resource").await.expect_err("HTTP 400");
        let diagnostics = error.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].chars().count(), 256);
        assert!(diagnostics[0].ends_with("..."));
        server.stop().await;
    });
}

#[test]
fn client_maps_timeouts_to_timeout_category() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![MockResponse::delayed(
            200,
            "{}",
            Duration::from_millis(400),
        )])
        .await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let options = HueClientOptions::new(
            HttpTimeouts::new(
                Duration::from_millis(80),
                Duration::from_millis(80),
                Duration::from_millis(80),
            )
            .expect("timeouts"),
            RetryPolicy::new(1, Duration::ZERO, Duration::ZERO).expect("retry"),
        );
        let client =
            HueClient::with_options(server.endpoint.clone(), trust, options).expect("client");
        let error = client.get("/clip/v2/resource").await.expect_err("timeout");
        assert_eq!(error.category(), ErrorCategory::Timeout);
        assert!(!error.to_string().contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn client_retries_idempotent_get_until_success() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            MockResponse::status(503, "unavailable"),
            MockResponse::ok("{\"ok\":true}"),
        ])
        .await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let options = HueClientOptions::new(
            HttpTimeouts::default(),
            RetryPolicy::new(3, Duration::ZERO, Duration::ZERO).expect("retry"),
        );
        let client =
            HueClient::with_options(server.endpoint.clone(), trust, options).expect("client");
        let response = client.get("/clip/v2/resource").await.expect("retried response");
        assert_eq!(response.status(), 200);
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|request| request.method == "GET"));
        server.stop().await;
    });
}

#[test]
fn client_stops_retrying_get_after_max_attempts() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            MockResponse::status(503, "unavailable"),
            MockResponse::status(503, "unavailable"),
            MockResponse::status(503, "unavailable"),
        ])
        .await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let options = HueClientOptions::new(
            HttpTimeouts::default(),
            RetryPolicy::new(2, Duration::ZERO, Duration::ZERO).expect("retry"),
        );
        let client =
            HueClient::with_options(server.endpoint.clone(), trust, options).expect("client");
        let error = client
            .get("/clip/v2/resource")
            .await
            .expect_err("retry exhaustion");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(503));
        assert_eq!(server.requests().len(), 2);
        server.stop().await;
    });
}

#[test]
fn client_does_not_retry_put_requests() {
    runtime().block_on(async {
        let server = MockBridge::start(vec![
            MockResponse::status(503, "unavailable"),
            MockResponse::ok("{\"ok\":true}"),
        ])
        .await;
        let trust = trust_for(BRIDGE_CERT_DER, APP_KEY);
        let options = HueClientOptions::new(
            HttpTimeouts::default(),
            RetryPolicy::new(3, Duration::ZERO, Duration::ZERO).expect("retry"),
        );
        let client =
            HueClient::with_options(server.endpoint.clone(), trust, options).expect("client");
        let body = "{\"on\":{\"on\":true}}";
        let error = client
            .put("/clip/v2/resource/light/test", body)
            .await
            .expect_err("put must not retry");
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(503));
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "PUT");
        assert_eq!(requests[0].body, body);
        assert_eq!(
            requests[0].header("content-type"),
            Some("application/json")
        );
        server.stop().await;
    });
}

#[test]
fn retry_and_timeout_configuration_validation_rejects_invalid_values() {
    assert_eq!(
        RetryPolicy::new(0, Duration::ZERO, Duration::ZERO)
            .expect_err("zero attempts")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        RetryPolicy::new(9, Duration::ZERO, Duration::ZERO)
            .expect_err("too many attempts")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        RetryPolicy::new(2, Duration::from_millis(10), Duration::from_millis(5))
            .expect_err("base above max")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        RetryPolicy::new(2, Duration::from_secs(31), Duration::from_secs(31))
            .expect_err("max above cap")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        HttpTimeouts::new(Duration::ZERO, Duration::from_secs(1), Duration::from_secs(1))
            .expect_err("zero connect")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        HttpTimeouts::new(Duration::from_secs(2), Duration::from_secs(1), Duration::from_secs(1))
            .expect_err("connect above total")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        HttpTimeouts::new(Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(1))
            .expect_err("read above total")
            .category(),
        ErrorCategory::Config
    );
}
