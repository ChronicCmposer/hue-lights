use std::fmt;
use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;

use crate::endpoint::BridgeEndpoint;
use crate::error::{ErrorCategory, HueError};
use crate::tls::{FingerprintMismatch, bridge_tls_config};
use crate::trust::BridgeTrustConfig;

const APPLICATION_KEY_HEADER: &str = "hue-application-key";
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BODY_SNIPPET_CHARS: usize = 256;

#[derive(Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    errors: Vec<ErrorItem>,
}

#[derive(Deserialize)]
struct ErrorItem {
    description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpTimeouts {
    connect: Duration,
    read: Duration,
    total: Duration,
}

impl HttpTimeouts {
    pub const DEFAULT_CONNECT: Duration = Duration::from_secs(5);
    pub const DEFAULT_READ: Duration = Duration::from_secs(10);
    pub const DEFAULT_TOTAL: Duration = Duration::from_secs(30);

    pub fn new(connect: Duration, read: Duration, total: Duration) -> Result<Self, HueError> {
        if connect.is_zero() || read.is_zero() || total.is_zero() {
            return Err(HueError::config("HTTP timeouts must be greater than zero"));
        }
        if connect > total {
            return Err(HueError::config(
                "HTTP connect timeout must not exceed total timeout",
            ));
        }
        if read > total {
            return Err(HueError::config(
                "HTTP read timeout must not exceed total timeout",
            ));
        }
        Ok(Self {
            connect,
            read,
            total,
        })
    }

    pub fn connect(&self) -> Duration {
        self.connect
    }

    pub fn read(&self) -> Duration {
        self.read
    }

    pub fn total(&self) -> Duration {
        self.total
    }
}

impl Default for HttpTimeouts {
    fn default() -> Self {
        Self {
            connect: Self::DEFAULT_CONNECT,
            read: Self::DEFAULT_READ,
            total: Self::DEFAULT_TOTAL,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    max_attempts: u32,
    base_delay: Duration,
    max_delay: Duration,
}

impl RetryPolicy {
    pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
    pub const DEFAULT_BASE_DELAY: Duration = Duration::from_millis(200);
    pub const DEFAULT_MAX_DELAY: Duration = Duration::from_secs(2);

    pub fn new(
        max_attempts: u32,
        base_delay: Duration,
        max_delay: Duration,
    ) -> Result<Self, HueError> {
        if max_attempts == 0 || max_attempts > 8 {
            return Err(HueError::config(
                "retry max_attempts must be between 1 and 8",
            ));
        }
        if base_delay > max_delay {
            return Err(HueError::config(
                "retry base_delay must not exceed max_delay",
            ));
        }
        if max_delay > Duration::from_secs(30) {
            return Err(HueError::config(
                "retry max_delay must be at most 30 seconds",
            ));
        }
        Ok(Self {
            max_attempts,
            base_delay,
            max_delay,
        })
    }

    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        self.delay(attempt.max(1))
    }

    pub fn base_delay(&self) -> Duration {
        self.base_delay
    }

    pub fn max_delay(&self) -> Duration {
        self.max_delay
    }

    fn delay(&self, attempt: u32) -> Duration {
        let multiplier = 1_u32
            .checked_shl(attempt.saturating_sub(1))
            .unwrap_or(u32::MAX);
        let capped = self
            .base_delay
            .saturating_mul(multiplier)
            .min(self.max_delay);
        if capped.is_zero() {
            return Duration::ZERO;
        }
        let mut bytes = [0u8; 8];
        match SystemRandom::new().fill(&mut bytes) {
            Ok(()) => {
                let fraction = u128::from(u64::from_be_bytes(bytes));
                let divisor = u128::from(u64::MAX) + 1;
                let nanos = capped.as_nanos().saturating_mul(fraction) / divisor;
                Duration::from_nanos(nanos.min(u128::from(u64::MAX)) as u64)
            }
            Err(_) => capped,
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: Self::DEFAULT_MAX_ATTEMPTS,
            base_delay: Self::DEFAULT_BASE_DELAY,
            max_delay: Self::DEFAULT_MAX_DELAY,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HueClientOptions {
    timeouts: HttpTimeouts,
    retry: RetryPolicy,
}

impl HueClientOptions {
    pub fn new(timeouts: HttpTimeouts, retry: RetryPolicy) -> Self {
        Self { timeouts, retry }
    }

    pub fn timeouts(&self) -> &HttpTimeouts {
        &self.timeouts
    }

    pub fn retry(&self) -> &RetryPolicy {
        &self.retry
    }
}

impl Default for HueClientOptions {
    fn default() -> Self {
        Self {
            timeouts: HttpTimeouts::default(),
            retry: RetryPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HueResponse {
    status: u16,
    body: String,
    server_time_ms: Option<u64>,
}

impl HueResponse {
    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn into_body(self) -> String {
        self.body
    }

    pub fn server_time_ms(&self) -> Option<u64> {
        self.server_time_ms
    }
}

pub struct HueClient {
    client: reqwest::Client,
    stream_client: reqwest::Client,
    endpoint: BridgeEndpoint,
    application_key: String,
    timeouts: HttpTimeouts,
    retry: RetryPolicy,
}

impl fmt::Debug for HueClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HueClient")
            .field("endpoint", &self.endpoint)
            .field("timeouts", &self.timeouts)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl HueClient {
    pub fn new(endpoint: BridgeEndpoint, trust: BridgeTrustConfig) -> Result<Self, HueError> {
        Self::with_options(endpoint, trust, HueClientOptions::default())
    }

    pub fn with_options(
        endpoint: BridgeEndpoint,
        trust: BridgeTrustConfig,
        options: HueClientOptions,
    ) -> Result<Self, HueError> {
        let tls_config = bridge_tls_config(trust.fingerprint())?;
        let application_key = trust.application_key().secret().to_owned();
        let header_value = HeaderValue::from_str(&application_key).map_err(|_| {
            HueError::config("HUE_APPLICATION_KEY cannot be used as an HTTP header value")
        })?;
        let mut default_headers = HeaderMap::new();
        default_headers.insert(HeaderName::from_static(APPLICATION_KEY_HEADER), header_value);
        let client = build_http_client(
            tls_config.clone(),
            default_headers.clone(),
            options.timeouts().connect(),
            options.timeouts().read(),
            Some(options.timeouts().total()),
            &application_key,
        )?;
        let stream_client = build_http_client(
            tls_config,
            default_headers,
            options.timeouts().connect(),
            options.timeouts().read(),
            None,
            &application_key,
        )?;
        Ok(Self {
            client,
            stream_client,
            endpoint,
            application_key,
            timeouts: *options.timeouts(),
            retry: *options.retry(),
        })
    }

    pub fn endpoint(&self) -> &BridgeEndpoint {
        &self.endpoint
    }

    pub fn timeouts(&self) -> &HttpTimeouts {
        &self.timeouts
    }

    pub fn retry_policy(&self) -> &RetryPolicy {
        &self.retry
    }

    pub async fn bridge_time_ms(&self) -> Result<u64, HueError> {
        let response = self.get("/clip/v2/resource/bridge").await?;
        response.server_time_ms().ok_or_else(|| {
            HueError::protocol("bridge response did not include a valid HTTP Date header")
        })
    }

    pub async fn get(&self, path: &str) -> Result<HueResponse, HueError> {
        let max_attempts = self.retry.max_attempts();
        let mut attempt = 1_u32;
        loop {
            match self
                .execute_once(reqwest::Method::GET, path, None)
                .await
            {
                Ok(response) => return Ok(response),
                Err(error) => {
                    if attempt >= max_attempts || !is_retryable(&error) {
                        return Err(error);
                    }
                    let delay = self.retry.delay(attempt);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    attempt += 1;
                }
            }
        }
    }

    pub async fn put(&self, path: &str, body: &str) -> Result<HueResponse, HueError> {
        self.execute_once(reqwest::Method::PUT, path, Some(body))
            .await
    }

    pub async fn post(&self, path: &str, body: &str) -> Result<HueResponse, HueError> {
        self.execute_once(reqwest::Method::POST, path, Some(body))
            .await
    }

    pub async fn delete(&self, path: &str) -> Result<HueResponse, HueError> {
        self.execute_once(reqwest::Method::DELETE, path, None)
            .await
    }

    fn request_url(&self, path: &str) -> String {
        let trimmed = path.trim_start_matches('/');
        if trimmed.is_empty() {
            format!("{}/", self.endpoint.base_url())
        } else {
            format!("{}/{}", self.endpoint.base_url(), trimmed)
        }
    }

    pub(crate) fn redact(&self, text: &str) -> String {
        redact_secret(text, &self.application_key)
    }

    pub(crate) fn application_key_secret(&self) -> &str {
        &self.application_key
    }

    pub(crate) async fn open_event_stream(&self) -> Result<reqwest::Response, HueError> {
        let path = crate::events::EVENTSTREAM_PATH;
        let url = self.request_url(path);
        let mut response = self
            .stream_client
            .get(&url)
            .header(ACCEPT, "text/event-stream")
            .send()
            .await
            .map_err(|error| self.map_reqwest_error(&reqwest::Method::GET, path, &error))?;
        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            let bytes = self
                .read_error_body(&reqwest::Method::GET, path, &mut response)
                .await?;
            let body = String::from_utf8_lossy(&bytes);
            let context = self.redact(&format!("GET {path} returned HTTP {status}"));
            return Err(HueError::http_status(status, context)
                .with_diagnostics(self.error_body_diagnostics(&body)));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split(';').next().unwrap_or_default().trim());
        if !content_type
            .map(|value| value.eq_ignore_ascii_case("text/event-stream"))
            .unwrap_or(false)
        {
            return Err(HueError::protocol(
                self.redact(&format!("GET {path} response is not text/event-stream")),
            ));
        }
        Ok(response)
    }

    async fn execute_once(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&str>,
    ) -> Result<HueResponse, HueError> {
        let url = self.request_url(path);
        let mut builder = self.client.request(method.clone(), &url);
        if let Some(body) = body {
            builder = builder
                .header(CONTENT_TYPE, "application/json")
                .body(body.to_owned());
        }
        let mut response = builder
            .send()
            .await
            .map_err(|error| self.map_reqwest_error(&method, path, &error))?;
        let status = response.status().as_u16();
        if !(200..=299).contains(&status) {
            let bytes = self.read_error_body(&method, path, &mut response).await?;
            let body = String::from_utf8_lossy(&bytes);
            let context = self.redact(&format!("{method} {path} returned HTTP {status}"));
            return Err(HueError::http_status(status, context)
                .with_diagnostics(self.error_body_diagnostics(&body)));
        }
        let server_time_ms = response
            .headers()
            .get(reqwest::header::DATE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_http_date_ms);
        let bytes = self.read_response_body(&method, path, &mut response).await?;
        let body = String::from_utf8(bytes).map_err(|_| {
            HueError::protocol(self.redact(&format!("{method} {path} response is not valid UTF-8")))
        })?;
        Ok(HueResponse {
            status,
            body,
            server_time_ms,
        })
    }

    async fn read_response_body(
        &self,
        method: &reqwest::Method,
        path: &str,
        response: &mut reqwest::Response,
    ) -> Result<Vec<u8>, HueError> {
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| self.map_reqwest_error(method, path, &error))?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(HueError::protocol(self.redact(&format!(
                    "{method} {path} response exceeds {MAX_RESPONSE_BYTES} bytes"
                ))));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn read_error_body(
        &self,
        method: &reqwest::Method,
        path: &str,
        response: &mut reqwest::Response,
    ) -> Result<Vec<u8>, HueError> {
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| self.map_reqwest_error(method, path, &error))?
        {
            let remaining = MAX_RESPONSE_BYTES.saturating_sub(bytes.len());
            if chunk.len() > remaining {
                bytes.extend_from_slice(&chunk[..remaining]);
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    fn error_body_diagnostics(&self, body: &str) -> Vec<String> {
        if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(body) {
            let diagnostics: Vec<String> = envelope
                .errors
                .into_iter()
                .map(|error| self.redact(&error.description))
                .collect();
            if !diagnostics.is_empty() {
                return diagnostics;
            }
        }
        let snippet = error_body_snippet(body);
        if snippet.is_empty() {
            Vec::new()
        } else {
            vec![self.redact(&snippet)]
        }
    }

    fn map_reqwest_error(
        &self,
        method: &reqwest::Method,
        path: &str,
        error: &reqwest::Error,
    ) -> HueError {
        map_reqwest_error(&self.application_key, method.as_str(), path, error)
    }
}

fn build_http_client(
    tls_config: rustls::ClientConfig,
    default_headers: HeaderMap,
    connect_timeout: Duration,
    read_timeout: Duration,
    total_timeout: Option<Duration>,
    application_key: &str,
) -> Result<reqwest::Client, HueError> {
    let mut builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(connect_timeout)
        .read_timeout(read_timeout)
        .gzip(true)
        .brotli(true)
        .deflate(true)
        .default_headers(default_headers);
    if let Some(total) = total_timeout {
        builder = builder.timeout(total);
    }
    builder.build().map_err(|error| {
        HueError::config(redact_secret(
            &format!("failed to build HTTP client: {error}"),
            application_key,
        ))
    })
}

pub(crate) fn map_reqwest_error(
    application_key: &str,
    method: &str,
    path: &str,
    error: &reqwest::Error,
) -> HueError {
    let redacted = redact_secret(&format!("{method} {path}: {error}"), application_key);
    if is_fingerprint_mismatch(error) {
        return HueError::tls(redact_secret(
            &format!("{method} {path}: bridge certificate fingerprint mismatch"),
            application_key,
        ));
    }
    if error.is_timeout() {
        return HueError::timeout(redacted);
    }
    if error.is_builder() {
        return HueError::config(redacted);
    }
    if is_tls_failure(error) {
        return HueError::tls(redacted);
    }
    HueError::http(redacted)
}

fn error_body_snippet(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= MAX_ERROR_BODY_SNIPPET_CHARS {
        return trimmed.to_owned();
    }
    let mut snippet: String = trimmed
        .chars()
        .take(MAX_ERROR_BODY_SNIPPET_CHARS - 3)
        .collect();
    snippet.push_str("...");
    snippet
}

fn is_retryable(error: &HueError) -> bool {
    match error.category() {
        ErrorCategory::Timeout => true,
        ErrorCategory::Http => match error.status_code() {
            Some(status) => matches!(status, 429 | 500 | 502 | 503 | 504),
            None => true,
        },
        _ => false,
    }
}

fn parse_http_date_ms(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.len() != 29 {
        return None;
    }
    if !bytes[0..3].iter().all(|byte| byte.is_ascii_alphabetic())
        || bytes[3] != b','
        || bytes[4] != b' '
        || bytes[7] != b' '
        || bytes[11] != b' '
        || bytes[16] != b' '
        || bytes[19] != b':'
        || bytes[22] != b':'
        || bytes[25] != b' '
        || &bytes[26..29] != b"GMT"
    {
        return None;
    }
    let day = parse_digits(&bytes[5..7])?;
    let month = match &bytes[8..11] {
        b"Jan" => 1,
        b"Feb" => 2,
        b"Mar" => 3,
        b"Apr" => 4,
        b"May" => 5,
        b"Jun" => 6,
        b"Jul" => 7,
        b"Aug" => 8,
        b"Sep" => 9,
        b"Oct" => 10,
        b"Nov" => 11,
        b"Dec" => 12,
        _ => return None,
    };
    let year = parse_digits(&bytes[12..16])?;
    let hour = parse_digits(&bytes[17..19])?;
    let minute = parse_digits(&bytes[20..22])?;
    let second = parse_digits(&bytes[23..25])?;
    if year < 1970
        || day == 0
        || day > http_month_days(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = http_days_from_civil(year, month, day);
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600)?
        .checked_add(i64::from(minute) * 60)?
        .checked_add(i64::from(second))?;
    let seconds = u64::try_from(seconds).ok()?;
    seconds.checked_mul(1000)
}

fn parse_digits(bytes: &[u8]) -> Option<u32> {
    let mut value = 0_u32;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}

fn http_is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn http_month_days(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if http_is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn http_days_from_civil(year: u32, month: u32, day: u32) -> i64 {
    let year = i64::from(year);
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month_offset = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * month_offset + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_owned();
    }
    text.replace(secret, "[REDACTED]")
}

fn error_chain_has<T: std::error::Error + 'static>(
    error: &(dyn std::error::Error + 'static),
) -> bool {
    if error.is::<T>() {
        return true;
    }
    if let Some(io_error) = error.downcast_ref::<std::io::Error>() {
        if let Some(inner) = io_error.get_ref() {
            if error_chain_has::<T>(inner) {
                return true;
            }
        }
    }
    error.source().map(error_chain_has::<T>).unwrap_or(false)
}

fn error_chain_text(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = String::new();
    let mut current = Some(error);
    while let Some(item) = current {
        if !text.is_empty() {
            text.push_str(": ");
        }
        text.push_str(&item.to_string());
        current = item.source();
    }
    text
}

fn is_fingerprint_mismatch(error: &reqwest::Error) -> bool {
    error_chain_has::<FingerprintMismatch>(error)
        || error_chain_text(error).contains("bridge certificate fingerprint mismatch")
}

fn is_tls_failure(error: &reqwest::Error) -> bool {
    error_chain_has::<rustls::Error>(error)
        || error_chain_text(error).contains("invalid peer certificate")
}
