use std::sync::{Arc, Mutex};

use hue_harness::{
    HostObserver, MAX_TOOL_LOG_CHARS, OBSERVER_EVENT_CONTEXT_PRUNED, OBSERVER_EVENT_REASONING,
    OBSERVER_EVENT_TEXT, OBSERVER_EVENT_TOOL_CALL_FINISHED, OBSERVER_EVENT_TOOL_CALL_STARTED,
    OBSERVER_EVENT_TURN_FINISHED, TextStreamSink, ToolLogEvent, ToolLogSink, resolve_startup,
    resolve_startup_with_discovery,
};
use libhue::{
    APPLICATION_KEY_ENV, BRIDGE_CERT_SHA256_ENV, BRIDGE_HOST_ENV, BridgeEndpoint,
    BridgeTrustConfig, ErrorCategory,
};
use serde_json::json;

const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const EXTRA_SECRET: &str = "extra-secret-token";

fn lookup_with(entries: &[(&str, &str)], secret: &str) -> impl Fn(&str) -> Option<String> {
    let entries: Vec<(String, String)> = entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let secret = secret.to_owned();
    move |name| match entries
        .iter()
        .find(|(entry_name, _)| entry_name == name)
        .map(|(_, value)| value.clone())
    {
        Some(value) => Some(value),
        None if name == APPLICATION_KEY_ENV => Some(secret.clone()),
        None if name == BRIDGE_CERT_SHA256_ENV => Some(FINGERPRINT.to_owned()),
        None => None,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn endpoint(value: &str) -> BridgeEndpoint {
    BridgeEndpoint::parse(value).expect("endpoint")
}

#[test]
fn startup_resolution_prefers_explicit_then_env_then_ssdp() {
    runtime().block_on(async {
        let resolved = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            lookup_with(&[(BRIDGE_HOST_ENV, "192.168.1.9")], APP_KEY),
            || async { panic!("discovery must not run when explicit bridge is set") },
        )
        .await
        .expect("explicit resolution");
        assert_eq!(resolved.endpoint().host().to_string(), "192.168.1.5");
        assert_eq!(resolved.endpoint().port(), 443);

        let resolved = resolve_startup_with_discovery(
            None,
            lookup_with(&[(BRIDGE_HOST_ENV, "192.168.1.9:8443")], APP_KEY),
            || async { panic!("discovery must not run when env bridge is set") },
        )
        .await
        .expect("env resolution");
        assert_eq!(resolved.endpoint().host().to_string(), "192.168.1.9");
        assert_eq!(resolved.endpoint().port(), 8443);

        let discovered = endpoint("192.168.1.20:9443");
        let expected = discovered.clone();
        let resolved = resolve_startup_with_discovery(
            None,
            lookup_with(&[], APP_KEY),
            move || {
                let discovered = discovered.clone();
                async move { Ok(discovered) }
            },
        )
        .await
        .expect("ssdp resolution");
        assert_eq!(resolved.endpoint(), &expected);
    });
}

#[test]
fn startup_resolution_wraps_lookup_through_public_entrypoint() {
    runtime().block_on(async {
        let resolved = resolve_startup(
            None,
            lookup_with(&[(BRIDGE_HOST_ENV, "10.0.0.2:443")], APP_KEY),
        )
        .await
        .expect("public resolution");
        assert_eq!(resolved.endpoint().host().to_string(), "10.0.0.2");
        assert_eq!(resolved.trust().fingerprint().to_string(), FINGERPRINT);
    });
}

#[test]
fn startup_resolution_rejects_missing_or_malformed_secrets_and_bridge_values() {
    runtime().block_on(async {
        let error = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            |_| None,
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("missing secrets");
        assert_eq!(error.category(), ErrorCategory::Config);
        assert!(error.to_string().contains("HUE_BRIDGE_CERT_SHA256"));

        let error = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            |name| match name {
                BRIDGE_CERT_SHA256_ENV => Some("short".to_owned()),
                APPLICATION_KEY_ENV => Some(APP_KEY.to_owned()),
                _ => None,
            },
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("malformed fingerprint");
        assert_eq!(error.category(), ErrorCategory::Config);
        assert!(!error.to_string().contains(APP_KEY));

        let error = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            |name| match name {
                BRIDGE_CERT_SHA256_ENV => Some(FINGERPRINT.to_owned()),
                APPLICATION_KEY_ENV => Some(String::new()),
                _ => None,
            },
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("empty application key");
        assert_eq!(error.category(), ErrorCategory::Config);

        let error = resolve_startup_with_discovery(
            Some("not a host/?secret"),
            lookup_with(&[], APP_KEY),
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("malformed explicit bridge");
        assert_eq!(error.category(), ErrorCategory::Config);

        let error = resolve_startup_with_discovery(
            None,
            lookup_with(&[(BRIDGE_HOST_ENV, "bad/host")], APP_KEY),
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("malformed env bridge");
        assert_eq!(error.category(), ErrorCategory::Config);
    });
}

struct TextSink {
    texts: Mutex<Vec<String>>,
    reasoning: Mutex<Vec<String>>,
}

impl TextSink {
    fn new() -> Self {
        Self {
            texts: Mutex::new(Vec::new()),
            reasoning: Mutex::new(Vec::new()),
        }
    }

    fn texts(&self) -> Vec<String> {
        self.texts.lock().expect("texts").clone()
    }

    fn reasoning(&self) -> Vec<String> {
        self.reasoning.lock().expect("reasoning").clone()
    }
}

impl TextStreamSink for TextSink {
    fn text_delta(&self, delta: &str) {
        self.texts.lock().expect("texts").push(delta.to_owned());
    }

    fn reasoning_delta(&self, delta: &str) {
        self.reasoning
            .lock()
            .expect("reasoning")
            .push(delta.to_owned());
    }
}

struct ToolSink {
    events: Mutex<Vec<ToolLogEvent>>,
}

impl ToolSink {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    fn events(&self) -> Vec<ToolLogEvent> {
        self.events.lock().expect("events").clone()
    }
}

impl ToolLogSink for ToolSink {
    fn tool_event(&self, event: &ToolLogEvent) {
        self.events.lock().expect("events").push(event.clone());
    }
}

fn observer(text_sink: &Arc<TextSink>, tool_sink: &Arc<ToolSink>) -> HostObserver {
    let trust = BridgeTrustConfig::from_strings(FINGERPRINT, APP_KEY).expect("trust");
    HostObserver::new(
        trust,
        Some(EXTRA_SECRET.to_owned()),
        text_sink.clone(),
        tool_sink.clone(),
    )
}

#[test]
fn observer_streams_text_and_reasoning_with_secrets_redacted() {
    let text_sink = Arc::new(TextSink::new());
    let tool_sink = Arc::new(ToolSink::new());
    let observer = observer(&text_sink, &tool_sink);
    observer
        .handle_event(
            OBSERVER_EVENT_TEXT,
            &json!({"delta": format!("token {APP_KEY} and {EXTRA_SECRET}")}).to_string(),
        )
        .expect("text");
    observer
        .handle_event(
            OBSERVER_EVENT_REASONING,
            &json!({"delta": format!("think {APP_KEY}")}).to_string(),
        )
        .expect("reasoning");
    observer
        .handle_event(OBSERVER_EVENT_TURN_FINISHED, "{}")
        .expect("turn finished");
    observer
        .handle_event(OBSERVER_EVENT_CONTEXT_PRUNED, "{}")
        .expect("context pruned");
    let texts = text_sink.texts();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0], "token [REDACTED] and [REDACTED]");
    assert!(!texts[0].contains(APP_KEY));
    assert!(!texts[0].contains(EXTRA_SECRET));
    let reasoning = text_sink.reasoning();
    assert_eq!(reasoning, vec!["think [REDACTED]".to_owned()]);
    assert!(tool_sink.events().is_empty());
}

#[test]
fn observer_logs_bounded_redacted_tool_start_and_finish() {
    let text_sink = Arc::new(TextSink::new());
    let tool_sink = Arc::new(ToolSink::new());
    let observer = observer(&text_sink, &tool_sink);
    let long_arguments = format!(
        "{{\"key\":\"{APP_KEY}\",\"extra\":\"{EXTRA_SECRET}\",\"pad\":\"{}\"}}",
        "x".repeat(MAX_TOOL_LOG_CHARS * 2)
    );
    observer
        .handle_event(
            OBSERVER_EVENT_TOOL_CALL_STARTED,
            &json!({
                "index": 2,
                "id": format!("call-{APP_KEY}"),
                "name": "hue_get_light",
                "arguments": long_arguments
            })
            .to_string(),
        )
        .expect("started");
    observer
        .handle_event(
            OBSERVER_EVENT_TOOL_CALL_FINISHED,
            &json!({
                "index": 2,
                "id": format!("call-{EXTRA_SECRET}"),
                "name": "hue_get_light",
                "arguments": "{}",
                "content": format!("result {APP_KEY} {}", "y".repeat(MAX_TOOL_LOG_CHARS * 2)),
                "is_error": true
            })
            .to_string(),
        )
        .expect("finished");
    let events = tool_sink.events();
    assert_eq!(events.len(), 2);
    match &events[0] {
        ToolLogEvent::Started {
            index,
            id,
            name,
            arguments,
        } => {
            assert_eq!(*index, 2);
            assert_eq!(id, "call-[REDACTED]");
            assert_eq!(name, "hue_get_light");
            assert!(arguments.chars().count() <= MAX_TOOL_LOG_CHARS);
            assert!(!arguments.contains(APP_KEY));
            assert!(!arguments.contains(EXTRA_SECRET));
        }
        other => panic!("unexpected tool event {other:?}"),
    }
    match &events[1] {
        ToolLogEvent::Finished {
            index,
            id,
            name,
            arguments,
            content,
            is_error,
        } => {
            assert_eq!(*index, 2);
            assert_eq!(id, "call-[REDACTED]");
            assert_eq!(name, "hue_get_light");
            assert_eq!(arguments, "{}");
            assert!(content.chars().count() <= MAX_TOOL_LOG_CHARS);
            assert!(!content.contains(APP_KEY));
            assert!(*is_error);
        }
        other => panic!("unexpected tool event {other:?}"),
    }
}

#[test]
fn observer_rejects_malformed_payloads_without_echoing_secrets() {
    let text_sink = Arc::new(TextSink::new());
    let tool_sink = Arc::new(ToolSink::new());
    let observer = observer(&text_sink, &tool_sink);
    for (event_type, payload) in [
        (OBSERVER_EVENT_TEXT, format!("not json {APP_KEY}")),
        (OBSERVER_EVENT_TEXT, "{}".to_owned()),
        (OBSERVER_EVENT_REASONING, "{\"delta\": 5}".to_owned()),
        (
            OBSERVER_EVENT_TOOL_CALL_STARTED,
            json!({"index": 1, "id": "x", "name": "y"}).to_string(),
        ),
        (
            OBSERVER_EVENT_TOOL_CALL_FINISHED,
            json!({
                "index": 1,
                "id": "x",
                "name": "y",
                "arguments": "{}",
                "content": "ok"
            })
            .to_string(),
        ),
        (
            99,
            json!({"delta": APP_KEY}).to_string(),
        ),
    ] {
        let error = observer
            .handle_event(event_type, &payload)
            .expect_err("malformed payload");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(!error.to_string().contains(APP_KEY));
        assert!(!error.to_string().contains(EXTRA_SECRET));
    }
    assert!(text_sink.texts().is_empty());
    assert!(text_sink.reasoning().is_empty());
    assert!(tool_sink.events().is_empty());
}
