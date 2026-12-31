use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::net::SocketAddr;
use std::os::raw::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

use hue_harness_core::{
    FileStateLogger, FileToolMetricsLogger, Harness, HarnessOptions, StateUpdateLogger,
    ToolExecutor, ToolMetricsLogger, ToolMetricsWarning, resolve_startup_with_discovery,
};
use hue_scheduler::{ScheduledJobOrigin, SchedulerStore};
use hue_tools::tool_definitions;
use libhue::{APPLICATION_KEY_ENV, BridgeTrustConfig, discover_bridge};
use serde_json::{Value, json};

use crate::args::ServerOptions;
use crate::events::{
    EventRecord, SCHEDULED_JOB_FINISHED_EVENT, event_type_definition, parse_event_stream_request,
};
use crate::libmcp::{
    EventReplayCallback, LibmcpInstance, LibmcpServerOptions, ToolExecutorCallback,
};
use crate::notifier::{EventSink, NotificationSource, Notifier};
use crate::service::{
    INSTANCE_NAME, SERVICE_HOST_NAME, SERVICE_TYPE, mdns_txt_json,
};
use crate::state_path::resolve_paths;

mod build_info {
    include!(env!("MCP_BUILD_INFO_RS"));
}

const SESSION_ID_META_KEY: &str = "ai.opencode/sessionID";
const MAX_REQUEST_BODY_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONCURRENT_TOOL_CALLS: u32 = 1;
const SHUTDOWN_TIMEOUT_MS: u32 = 5000;

thread_local! {
    static TOOL_RESULT: RefCell<Option<CString>> = const { RefCell::new(None) };
    static REPLAY_RESULT: RefCell<Option<CString>> = const { RefCell::new(None) };
}

struct CallbackState {
    executor: OnceLock<ToolExecutor>,
    trust: BridgeTrustConfig,
    source: NotificationSource,
}

fn c_string_or_fallback(text: String) -> CString {
    CString::new(text).unwrap_or_default()
}

fn set_tool_result(text: String) -> *const c_char {
    TOOL_RESULT.with(|slot| {
        let value = c_string_or_fallback(text);
        let pointer = value.as_ptr();
        *slot.borrow_mut() = Some(value);
        pointer
    })
}

fn set_replay_result(text: String) -> *const c_char {
    REPLAY_RESULT.with(|slot| {
        let value = c_string_or_fallback(text);
        let pointer = value.as_ptr();
        *slot.borrow_mut() = Some(value);
        pointer
    })
}

fn read_c_string(pointer: *const c_char, field: &str) -> Result<String, String> {
    if pointer.is_null() {
        return Err(format!("{field} must not be null"));
    }
    unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| format!("{field} must be valid UTF-8"))
}

fn internal_error_content(message: &str) -> String {
    json!({
        "ok": false,
        "error": {
            "category": "internal",
            "message": message,
        }
    })
    .to_string()
}

fn origin_from_metadata(metadata_json: &str) -> Option<ScheduledJobOrigin> {
    let value: Value = serde_json::from_str(metadata_json).ok()?;
    let session_id = value.get(SESSION_ID_META_KEY)?.as_str()?;
    ScheduledJobOrigin::new(session_id.to_owned()).ok()
}

fn event_record_json(record: &EventRecord) -> String {
    json!({
        "eventId": record.event_id(),
        "name": SCHEDULED_JOB_FINISHED_EVENT,
        "timestamp": record.timestamp(),
        "data": record.data(),
        "cursor": record.cursor(),
    })
    .to_string()
}

unsafe extern "C" fn tool_executor_callback(
    user_data: *mut c_void,
    tool_name: *const c_char,
    arguments_json: *const c_char,
    request_metadata_json: *const c_char,
    out_is_error: *mut c_int,
) -> *const c_char {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() {
            return Err("tool callback state is unavailable".to_owned());
        }
        let state = unsafe { &*(user_data as *const CallbackState) };
        let tool_name = read_c_string(tool_name, "tool_name")?;
        let arguments_json = read_c_string(arguments_json, "arguments_json")?;
        let metadata_json = read_c_string(request_metadata_json, "request_metadata_json")?;
        let origin = origin_from_metadata(&metadata_json);
        let executor = state
            .executor
            .get()
            .ok_or_else(|| "tool executor is not ready".to_owned())?;
        let outcome = executor.execute_json_with_job_origin(&tool_name, &arguments_json, origin);
        let content = state.trust.redact(outcome.content());
        Ok::<_, String>((content, outcome.is_error()))
    }));
    let (content, is_error) = match outcome {
        Ok(Ok(value)) => value,
        Ok(Err(message)) => (internal_error_content(&message), true),
        Err(_) => (internal_error_content("tool execution panicked"), true),
    };
    if !out_is_error.is_null() {
        unsafe { *out_is_error = if is_error { 1 } else { 0 } };
    }
    set_tool_result(content)
}

unsafe extern "C" fn event_replay_callback(
    user_data: *mut c_void,
    request_json: *const c_char,
    out_result_json: *mut *const c_char,
    out_error_message: *mut *const c_char,
) -> c_int {
    if !out_result_json.is_null() {
        unsafe { *out_result_json = ptr::null() };
    }
    if !out_error_message.is_null() {
        unsafe { *out_error_message = ptr::null() };
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() {
            return Err("event replay callback state is unavailable".to_owned());
        }
        let state = unsafe { &*(user_data as *const CallbackState) };
        let request_json = read_c_string(request_json, "request_json")?;
        let value: Value = serde_json::from_str(&request_json)
            .map_err(|error| format!("invalid event replay request: {error}"))?;
        let request = parse_event_stream_request(&value)?;
        let plan = state
            .source
            .replay_plan(request.session_id(), request.cursor())
            .map_err(|error| error.to_string())?;
        let events: Vec<Value> = plan
            .records()
            .iter()
            .map(|record| {
                json!({
                    "eventId": record.event_id(),
                    "name": SCHEDULED_JOB_FINISHED_EVENT,
                    "timestamp": record.timestamp(),
                    "data": record.data(),
                    "cursor": record.cursor(),
                })
            })
            .collect();
        let response = json!({
            "events": events,
            "status": {
                "cursor": plan.cursor(),
                "truncated": plan.truncated(),
                "hasMore": false,
            },
        })
        .to_string();
        if !plan.pending_ids().is_empty() {
            state
                .source
                .acknowledge(plan.pending_ids())
                .map_err(|error| error.to_string())?;
        }
        Ok(response)
    }));
    match result {
        Ok(Ok(response)) => {
            let pointer = set_replay_result(response);
            if !out_result_json.is_null() {
                unsafe { *out_result_json = pointer };
            }
            0
        }
        Ok(Err(message)) => {
            let pointer = set_replay_result(message);
            if !out_error_message.is_null() {
                unsafe { *out_error_message = pointer };
            }
            1
        }
        Err(_) => {
            let pointer = set_replay_result("event replay callback panicked".to_owned());
            if !out_error_message.is_null() {
                unsafe { *out_error_message = pointer };
            }
            1
        }
    }
}

fn normalize_libmcp_error(message: String) -> String {
    match message.strip_prefix("failed to bind HTTP listener on ") {
        Some(rest) => format!("failed to bind loopback HTTP listener on {rest}"),
        None => message,
    }
}

struct LibmcpEventSink {
    server: Arc<OnceLock<Arc<LibmcpInstance>>>,
}

impl EventSink for LibmcpEventSink {
    fn active_for_session(&self, _session_id: &str) -> bool {
        true
    }

    fn publish(&self, record: EventRecord) -> usize {
        let Some(server) = self.server.get() else {
            return 0;
        };
        match server.publish_event(&event_record_json(&record)) {
            Ok(()) => 1,
            Err(_) => 0,
        }
    }
}

pub struct Server {
    address: SocketAddr,
    harness: Option<Harness>,
    libmcp: Option<Arc<LibmcpInstance>>,
    notifier: Option<Notifier>,
    callback_state: Arc<CallbackState>,
}

impl Server {
    pub fn start<F>(options: &ServerOptions, env: &F) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<String>,
    {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| format!("could not build runtime: {error}"))?;
        let resolution = runtime
            .block_on(resolve_startup_with_discovery(
                options.bridge(),
                env,
                discover_bridge,
            ))
            .map_err(|error| error.to_string())?;
        drop(runtime);
        let (endpoint, trust) = resolution.into_parts();
        let paths = resolve_paths(options.state_dir(), env)?;
        let preflight = if options.port() == 0 {
            None
        } else {
            Some(
                std::net::TcpListener::bind(("127.0.0.1", options.port())).map_err(|error| {
                    format!(
                        "failed to bind loopback HTTP listener on 127.0.0.1:{}: {error}",
                        options.port()
                    )
                })?,
            )
        };
        let app_key = env(APPLICATION_KEY_ENV).unwrap_or_default();
        let secrets = [app_key.as_str()];
        let logger: Arc<dyn StateUpdateLogger> =
            match FileStateLogger::open_with_redaction(paths.state_log(), &secrets) {
                Ok(logger) => Arc::new(logger),
                Err(error) => return Err(error.to_string()),
            };
        let metrics_logger: Arc<dyn ToolMetricsLogger> =
            match FileToolMetricsLogger::open(paths.metrics_log()) {
                Ok(logger) => Arc::new(logger),
                Err(error) => return Err(error.to_string()),
            };
        let warning_secret = app_key.clone();
        let warning: ToolMetricsWarning = Arc::new(move |message: &str| {
            eprintln!(
                "hue-lights-mcp: {}",
                redact_secret(&warning_secret, message)
            );
        });
        let scheduler_store = SchedulerStore::new(paths.scheduler());
        let harness_options = HarnessOptions::new(endpoint, trust.clone())
            .with_logger(logger)
            .with_scheduler_store(scheduler_store.clone())
            .with_tool_metrics(metrics_logger, warning);
        let harness = match Harness::start(harness_options) {
            Ok(harness) => harness,
            Err(error) => return Err(error.to_string()),
        };
        let source = NotificationSource::new(scheduler_store, vec![app_key.clone()]);
        let state = Arc::new(CallbackState {
            executor: OnceLock::new(),
            trust: trust.clone(),
            source: source.clone(),
        });
        let _ = state.executor.set(harness.tool_executor());
        let tools_json = match serde_json::to_string(
            &tool_definitions()
                .iter()
                .map(|definition| definition.to_json())
                .collect::<Vec<_>>(),
        ) {
            Ok(text) => text,
            Err(error) => {
                let _ = harness.shutdown();
                return Err(format!("failed to encode Hue tool definitions: {error}"));
            }
        };
        let events_json = match serde_json::to_string(&vec![event_type_definition()]) {
            Ok(text) => text,
            Err(error) => {
                let _ = harness.shutdown();
                return Err(format!("failed to encode Hue event definitions: {error}"));
            }
        };
        let bind_address = match CString::new("127.0.0.1") {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("loopback bind address is invalid".to_owned());
            }
        };
        let tools_c = match CString::new(tools_json) {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("Hue tool definitions contain a NUL byte".to_owned());
            }
        };
        let events_c = match CString::new(events_json) {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("Hue event definitions contain a NUL byte".to_owned());
            }
        };
        let service_type = match CString::new(SERVICE_TYPE) {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("mDNS service type is invalid".to_owned());
            }
        };
        let instance_name = match CString::new(INSTANCE_NAME) {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("mDNS instance name is invalid".to_owned());
            }
        };
        let host_name = match CString::new(SERVICE_HOST_NAME) {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("mDNS host name is invalid".to_owned());
            }
        };
        let txt_json = match CString::new(mdns_txt_json()) {
            Ok(value) => value,
            Err(_) => {
                let _ = harness.shutdown();
                return Err("mDNS TXT records contain a NUL byte".to_owned());
            }
        };
        let server_slot = Arc::new(OnceLock::new());
        let sink = LibmcpEventSink {
            server: Arc::clone(&server_slot),
        };
        let mut notifier = match Notifier::start(source, sink) {
            Ok(notifier) => notifier,
            Err(error) => {
                let _ = harness.shutdown();
                return Err(error);
            }
        };
        drop(preflight);
        let callback_user_data = Arc::as_ptr(&state).cast_mut().cast::<c_void>();
        let tool_executor: ToolExecutorCallback = tool_executor_callback;
        let event_replay: EventReplayCallback = event_replay_callback;
        let raw_options = LibmcpServerOptions {
            bind_address: bind_address.as_ptr(),
            port: options.port(),
            tools_json: tools_c.as_ptr(),
            tool_executor: Some(tool_executor),
            events_json: events_c.as_ptr(),
            event_replay: Some(event_replay),
            mdns_service_type: service_type.as_ptr(),
            mdns_instance_name: instance_name.as_ptr(),
            mdns_host_name: host_name.as_ptr(),
            mdns_txt_json: txt_json.as_ptr(),
            user_data: callback_user_data,
            max_concurrent_tool_calls: MAX_CONCURRENT_TOOL_CALLS,
            shutdown_timeout_ms: SHUTDOWN_TIMEOUT_MS,
            max_request_body_bytes: MAX_REQUEST_BODY_BYTES,
        };
        let libmcp = match LibmcpInstance::new(&raw_options)
            .map_err(normalize_libmcp_error)
            .and_then(|instance| {
                let instance = Arc::new(instance);
                instance.start().map_err(normalize_libmcp_error)?;
                Ok(instance)
            }) {
            Ok(instance) => instance,
            Err(error) => {
                let _ = notifier.shutdown();
                let _ = harness.shutdown();
                return Err(error);
            }
        };
        let port = match libmcp.port() {
            Ok(port) => port,
            Err(error) => {
                let _ = notifier.shutdown();
                let _ = libmcp.stop();
                let _ = harness.shutdown();
                return Err(normalize_libmcp_error(error));
            }
        };
        let _ = server_slot.set(Arc::clone(&libmcp));
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        Ok(Self {
            address,
            harness: Some(harness),
            libmcp: Some(libmcp),
            notifier: Some(notifier),
            callback_state: state,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    pub fn publish_event(&self, record: &EventRecord) -> Result<(), String> {
        let server = self
            .libmcp
            .as_ref()
            .ok_or_else(|| "server is not running".to_owned())?;
        server.publish_event(&event_record_json(record))
    }

    pub fn shutdown(mut self) -> Result<(), String> {
        let notifier_result = self.stop_notifier();
        let libmcp_result = self.stop_libmcp();
        let harness_result = match self.harness.take() {
            Some(harness) => harness
                .shutdown()
                .map_err(|error| format!("harness shutdown failed: {error}")),
            None => Ok(()),
        };
        notifier_result?;
        libmcp_result?;
        harness_result?;
        Ok(())
    }

    fn stop_notifier(&mut self) -> Result<(), String> {
        match self.notifier.take() {
            Some(mut notifier) => notifier.shutdown(),
            None => Ok(()),
        }
    }

    fn stop_libmcp(&mut self) -> Result<(), String> {
        let Some(server) = self.libmcp.take() else {
            return Ok(());
        };
        let result = server.stop();
        drop(server);
        result
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop_notifier();
        let _ = self.stop_libmcp();
        if let Some(harness) = self.harness.take() {
            let _ = harness.shutdown();
        }
        let _ = &self.callback_state;
    }
}

fn redact_secret(secret: &str, text: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

pub fn run<F>(args: &[String], env: F) -> u8
where
    F: Fn(&str) -> Option<String>,
{
    let app_key = env(APPLICATION_KEY_ENV).unwrap_or_default();
    let command = match crate::args::parse_args(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("hue-lights-mcp: {}\n{}", error.message(), crate::args::USAGE);
            return 2;
        }
    };
    let options = match command {
        crate::args::Command::Help => {
            println!("{}", crate::args::help_text());
            return 0;
        }
        crate::args::Command::Version => {
            println!(
                "{}",
                crate::args::version_text(build_info::VERSION, build_info::COMMIT)
            );
            return 0;
        }
        crate::args::Command::Run(options) => options,
    };
    if let Err(error) = install_signal_handlers() {
        eprintln!("hue-lights-mcp: startup failed: {error}");
        return 1;
    }
    SHUTDOWN_SIGNAL.store(false, std::sync::atomic::Ordering::SeqCst);
    let server = match Server::start(&options, &env) {
        Ok(server) => server,
        Err(error) => {
            eprintln!(
                "hue-lights-mcp: startup failed: {}",
                redact_secret(&app_key, &error)
            );
            return 1;
        }
    };
    eprintln!("hue-lights-mcp: listening on http://{}/mcp", server.local_addr());
    while !shutdown_signal_received() {
        thread::sleep(Duration::from_millis(20));
    }
    match server.shutdown() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!(
                "hue-lights-mcp: shutdown failed: {}",
                redact_secret(&app_key, &error)
            );
            1
        }
    }
}

static SHUTDOWN_SIGNAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

extern "C" fn handle_signal(_signal: libc::c_int) {
    SHUTDOWN_SIGNAL.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn install_signal_handlers() -> Result<(), String> {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handle_signal as usize;
    if unsafe { libc::sigemptyset(&mut action.sa_mask) } != 0 {
        return Err("failed to initialize signal mask".to_owned());
    }
    action.sa_flags = 0;
    for signal in [libc::SIGTERM, libc::SIGINT] {
        if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
            return Err(format!("failed to install signal handler {signal}"));
        }
    }
    Ok(())
}

fn shutdown_signal_received() -> bool {
    SHUTDOWN_SIGNAL.load(std::sync::atomic::Ordering::SeqCst)
}
