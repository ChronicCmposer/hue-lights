mod args;
mod ffi;
mod notifications;
mod output;
mod snapshot;
mod state_path;

use std::ffi::{CStr, CString};
use std::future::Future;
use std::io::BufRead;
use std::os::raw::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use hue_harness_core::{
    FileStateLogger, FileToolMetricsLogger, Harness, HarnessOptions, SchedulerInbox,
    StateUpdateLogger, ToolExecutor, ToolMetricsLogger, ToolMetricsWarning,
    resolve_startup_with_discovery,
};
use hue_scheduler::SchedulerStore;
use libhue::{
    APPLICATION_KEY_ENV, BridgeEndpoint, BridgeTrustConfig, HueError, discover_bridge,
};

pub use args::{CliError, Command, RunOptions, USAGE, help_text, parse_args, version_text};
pub use output::{HostStreams, SharedWriter};
pub use snapshot::{build_snapshot, snapshot_from_state};
pub use state_path::{
    APP_DIR, METRICS_LOG_FILE, SCHEDULER_FILE, STATE_LOG_ENV, STATE_LOG_FILE,
    resolve_metrics_log_path, resolve_scheduler_store_path, resolve_state_log_path,
};

mod build_info {
    include!(env!("HOST_BUILD_INFO_RS"));
}

const TOOL_ERROR_BYTES: &[u8] =
    b"{\"ok\":false,\"error\":{\"category\":\"internal\",\"message\":\"tool execution failed\"}}\0";

struct SessionIoState {
    stdin: Mutex<Box<dyn BufRead>>,
    stdout: SharedWriter,
    stderr: SharedWriter,
    line_buffer: Mutex<Option<CString>>,
    is_tty: bool,
}

impl SessionIoState {
    fn store_line(&self, text: String) -> Option<*const c_char> {
        let cstring = CString::new(text).ok()?;
        let pointer = cstring.as_ptr();
        let mut guard = self
            .line_buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(cstring);
        Some(pointer)
    }
}

struct NotificationState {
    inbox: SchedulerInbox,
    secrets: Vec<String>,
    stderr: SharedWriter,
    frame: Mutex<Option<CString>>,
    wake_fd: AtomicI32,
}

impl Drop for NotificationState {
    fn drop(&mut self) {
        self.inbox.clear_injected();
        let fd = self.wake_fd.swap(-1, Ordering::AcqRel);
        self.inbox.store().clear_notification_wake_fd();
        if fd >= 0 {
            unsafe {
                let _ = libc::close(fd);
            }
        }
    }
}

struct CallbackContext {
    executor: ToolExecutor,
    trust: BridgeTrustConfig,
    executor_output: Mutex<Option<CString>>,
    io: Option<SessionIoState>,
    notifications: Option<NotificationState>,
}

impl CallbackContext {
    fn store_output(&self, content: &str) -> Option<*const c_char> {
        let cstring = CString::new(content).ok()?;
        let pointer = cstring.as_ptr();
        let mut guard = self
            .executor_output
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(cstring);
        Some(pointer)
    }
}

fn tool_error_pointer() -> *const c_char {
    TOOL_ERROR_BYTES.as_ptr().cast()
}

unsafe extern "C" fn tool_executor_callback(
    user_data: *mut c_void,
    tool_name: *const c_char,
    arguments_json: *const c_char,
    out_is_error: *mut c_int,
) -> *const c_char {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if !out_is_error.is_null() {
            unsafe { *out_is_error = 1 };
        }
        if user_data.is_null() {
            return tool_error_pointer();
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        if tool_name.is_null() || arguments_json.is_null() {
            return tool_error_pointer();
        }
        let name = match unsafe { CStr::from_ptr(tool_name) }.to_str() {
            Ok(name) => name,
            Err(_) => return tool_error_pointer(),
        };
        let arguments = match unsafe { CStr::from_ptr(arguments_json) }.to_str() {
            Ok(arguments) => arguments,
            Err(_) => return tool_error_pointer(),
        };
        let tool_outcome = context.executor.execute_json(name, arguments);
        let content = context.trust.redact(tool_outcome.content());
        let is_error = tool_outcome.is_error();
        match context.store_output(&content) {
            Some(pointer) => {
                if !out_is_error.is_null() {
                    unsafe { *out_is_error = if is_error { 1 } else { 0 } };
                }
                pointer
            }
            None => tool_error_pointer(),
        }
    }));
    match outcome {
        Ok(pointer) => pointer,
        Err(_) => {
            if !out_is_error.is_null() {
                unsafe { *out_is_error = 1 };
            }
            tool_error_pointer()
        }
    }
}

unsafe extern "C" fn read_line_callback(
    user_data: *mut c_void,
    out_text: *mut *const c_char,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() || out_text.is_null() {
            return ffi::LIBHARNESS_READ_ERROR;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        let Some(io) = context.io.as_ref() else {
            return ffi::LIBHARNESS_READ_ERROR;
        };
        let mut line = String::new();
        let read_result = {
            let mut stdin = io
                .stdin
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            stdin.read_line(&mut line)
        };
        let read = match read_result {
            Ok(read) => read,
            Err(error) => {
                let message = format!("failed to read input: {error}");
                let Some(pointer) = io.store_line(message) else {
                    return ffi::LIBHARNESS_READ_ERROR;
                };
                unsafe { *out_text = pointer };
                return ffi::LIBHARNESS_READ_ERROR;
            }
        };
        if read == 0 {
            return ffi::LIBHARNESS_READ_EOF;
        }
        let content = line.trim_end_matches(['\n', '\r']).to_owned();
        let pointer = match io.store_line(content) {
            Some(pointer) => pointer,
            None => match io.store_line("failed to read input: line contains a NUL byte".to_owned())
            {
                Some(pointer) => {
                    unsafe { *out_text = pointer };
                    return ffi::LIBHARNESS_READ_ERROR;
                }
                None => return ffi::LIBHARNESS_READ_ERROR,
            },
        };
        unsafe { *out_text = pointer };
        ffi::LIBHARNESS_READ_LINE
    }));
    outcome.unwrap_or(ffi::LIBHARNESS_READ_ERROR)
}

unsafe extern "C" fn write_output_callback(
    user_data: *mut c_void,
    stream: c_int,
    bytes: *const c_char,
    length: usize,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() {
            return 1;
        }
        if length > 0 && bytes.is_null() {
            return 1;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        let Some(io) = context.io.as_ref() else {
            return 1;
        };
        let writer = match stream {
            ffi::LIBHARNESS_STREAM_STDOUT => &io.stdout,
            ffi::LIBHARNESS_STREAM_STDERR => &io.stderr,
            _ => return 1,
        };
        if length > 0 {
            let slice = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), length) };
            writer.write_bytes(slice);
            writer.flush();
        }
        0
    }));
    outcome.unwrap_or(1)
}

unsafe extern "C" fn is_tty_callback(user_data: *mut c_void) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() {
            return 0;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        match context.io.as_ref() {
            Some(io) if io.is_tty => 1,
            _ => 0,
        }
    }));
    outcome.unwrap_or(0)
}

unsafe extern "C" fn clear_screen_callback(user_data: *mut c_void) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() {
            return 1;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        if context.io.is_some() { 0 } else { 1 }
    }));
    outcome.unwrap_or(1)
}

unsafe extern "C" fn external_message_next_callback(user_data: *mut c_void) -> *const c_char {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() {
            return ptr::null();
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        let Some(state) = context.notifications.as_ref() else {
            return ptr::null();
        };
        if !state.inbox.store().has_pending_notifications_hint() {
            return ptr::null();
        }
        let notification = match state.inbox.next_pending() {
            Ok(Some(notification)) => notification,
            Ok(None) => return ptr::null(),
            Err(error) => {
                write_notification_error(
                    state,
                    &format!("scheduler notification poll failed: {error}"),
                );
                return ptr::null();
            }
        };
        let secrets: Vec<&str> = state.secrets.iter().map(String::as_str).collect();
        let frame = match notifications::build_frame(&notification, &secrets) {
            Ok(frame) => frame,
            Err(error) => {
                write_notification_error(state, &error);
                return ptr::null();
            }
        };
        let cstring = match CString::new(frame) {
            Ok(cstring) => cstring,
            Err(_) => {
                write_notification_error(state, "synthetic notification frame contains a NUL byte");
                return ptr::null();
            }
        };
        let pointer = cstring.as_ptr();
        let mut guard = state
            .frame
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(cstring);
        pointer
    }));
    match outcome {
        Ok(pointer) => pointer,
        Err(_) => ptr::null(),
    }
}

unsafe extern "C" fn external_message_wake_callback(user_data: *mut c_void, wake_fd: c_int) {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if wake_fd >= 0 && user_data.is_null() {
            unsafe {
                let _ = libc::close(wake_fd);
            }
            return;
        }
        if wake_fd < 0 {
            return;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        let Some(state) = context.notifications.as_ref() else {
            unsafe {
                let _ = libc::close(wake_fd);
            }
            return;
        };
        let previous = state.wake_fd.swap(wake_fd, Ordering::AcqRel);
        if previous >= 0 {
            unsafe {
                let _ = libc::close(previous);
            }
        }
        state.inbox.store().set_notification_wake_fd(wake_fd);
    }));
    if outcome.is_err() && wake_fd >= 0 {
        unsafe {
            let _ = libc::close(wake_fd);
        }
    }
}

unsafe extern "C" fn external_message_ack_callback(
    user_data: *mut c_void,
    message_id: *const c_char,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() || message_id.is_null() {
            return 1;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        let Some(state) = context.notifications.as_ref() else {
            return 1;
        };
        let id = match unsafe { CStr::from_ptr(message_id) }.to_str() {
            Ok(id) => id,
            Err(_) => return 1,
        };
        match state.inbox.acknowledge(id) {
            Ok(()) => 0,
            Err(error) => {
                write_notification_error(
                    state,
                    &format!("acknowledge scheduler notification {id} failed: {error}"),
                );
                1
            }
        }
    }));
    match outcome {
        Ok(code) => code,
        Err(_) => 1,
    }
}

fn write_notification_error(state: &NotificationState, message: &str) {
    let secrets: Vec<&str> = state.secrets.iter().map(String::as_str).collect();
    write_error(&state.stderr, &secrets, message);
}

fn redact_message(secrets: &[&str], text: &str) -> String {
    let mut ordered: Vec<&str> = secrets
        .iter()
        .copied()
        .filter(|secret| !secret.is_empty())
        .collect();
    ordered.sort_by(|left, right| right.len().cmp(&left.len()));
    let mut redacted = text.to_owned();
    for secret in ordered {
        redacted = redacted.replace(secret, "[REDACTED]");
    }
    redacted
}

fn write_error(stderr: &SharedWriter, secrets: &[&str], message: &str) {
    let safe = redact_message(secrets, message);
    stderr.write_str(&format!("hue-harness: {safe}\n"));
    stderr.flush();
}

fn write_usage_error(stderr: &SharedWriter, message: &str) {
    stderr.write_str(&format!("hue-harness: {message}\n{USAGE}\n"));
    stderr.flush();
}

pub fn run_main(args: &[String]) -> u8 {
    let mut streams = HostStreams::stdio();
    let code = run_host(
        args,
        &|name| std::env::var(name).ok(),
        discover_bridge,
        &mut streams,
    );
    streams.stdout.flush();
    streams.stderr.flush();
    code
}

pub fn run_host<F, D, Fut>(
    args: &[String],
    env: &F,
    discover: D,
    streams: &mut HostStreams,
) -> u8
where
    F: Fn(&str) -> Option<String>,
    D: FnOnce() -> Fut,
    Fut: Future<Output = Result<BridgeEndpoint, HueError>>,
{
    let stdout = streams.stdout.clone();
    let stderr = streams.stderr.clone();
    let command = match parse_args(args) {
        Ok(command) => command,
        Err(error) => {
            write_usage_error(&stderr, error.message());
            return 2;
        }
    };
    let options = match command {
        Command::Help => {
            stdout.write_str(&help_text());
            stdout.write_str("\n");
            stdout.flush();
            return 0;
        }
        Command::Version => {
            stdout.write_str(&version_text(build_info::VERSION, build_info::COMMIT));
            stdout.write_str("\n");
            stdout.flush();
            return 0;
        }
        Command::Run(options) => options,
    };
    let app_key = env(APPLICATION_KEY_ENV).unwrap_or_default();
    let startup_secrets = [app_key.as_str()];
    let config = match ffi::load_config(options.config_path.as_deref()) {
        Ok(config) => config,
        Err(message) => {
            write_error(&stderr, &startup_secrets, &format!("startup failed: {message}"));
            return 1;
        }
    };
    let resolved_config_path = match ffi::resolve_config_path(options.config_path.as_deref()) {
        Ok(path) => path,
        Err(message) => {
            write_error(&stderr, &startup_secrets, &format!("startup failed: {message}"));
            return 1;
        }
    };
    let secrets = [config.api_token.as_str(), app_key.as_str()];
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            write_error(
                &stderr,
                &secrets,
                &format!("startup failed: could not build runtime: {error}"),
            );
            return 1;
        }
    };
    let resolution = match runtime.block_on(resolve_startup_with_discovery(
        options.bridge.as_deref(),
        |name| env(name),
        discover,
    )) {
        Ok(resolution) => resolution,
        Err(error) => {
            write_error(
                &stderr,
                &secrets,
                &format!("startup failed: {error}"),
            );
            return 1;
        }
    };
    let (endpoint, trust) = resolution.into_parts();
    let log_path = match resolve_state_log_path(env) {
        Ok(path) => path,
        Err(message) => {
            write_error(&stderr, &secrets, &format!("startup failed: {message}"));
            return 1;
        }
    };
    let logger: Arc<dyn StateUpdateLogger> =
        match FileStateLogger::open_with_redaction(&log_path, &secrets) {
            Ok(logger) => Arc::new(logger),
            Err(error) => {
                write_error(
                    &stderr,
                    &secrets,
                    &format!("startup failed: {error}"),
                );
                return 1;
            }
        };
    let metrics_path = resolve_metrics_log_path(&log_path);
    let metrics_logger: Option<Arc<dyn ToolMetricsLogger>> =
        match FileToolMetricsLogger::open(&metrics_path) {
            Ok(logger) => Some(Arc::new(logger)),
            Err(error) => {
                write_error(
                    &stderr,
                    &secrets,
                    &format!("tool metrics log unavailable: {error}"),
                );
                None
            }
        };
    let scheduler_path = match resolve_scheduler_store_path(env) {
        Ok(path) => path,
        Err(message) => {
            write_error(&stderr, &secrets, &format!("startup failed: {message}"));
            return 1;
        }
    };
    let mut harness_options = HarnessOptions::new(endpoint, trust.clone())
        .with_logger(logger)
        .with_scheduler_store(SchedulerStore::new(scheduler_path));
    if let Some(metrics_logger) = metrics_logger {
        let warning_stderr = stderr.clone();
        let warning_secrets = [config.api_token.clone(), app_key.clone()];
        let warning: ToolMetricsWarning = Arc::new(move |message: &str| {
            let refs: Vec<&str> = warning_secrets.iter().map(String::as_str).collect();
            write_error(&warning_stderr, &refs, message);
        });
        harness_options = harness_options.with_tool_metrics(metrics_logger, warning);
    }
    let harness = match Harness::start(harness_options) {
        Ok(harness) => harness,
        Err(error) => {
            write_error(
                &stderr,
                &secrets,
                &format!("startup failed: {error}"),
            );
            return 1;
        }
    };
    let outcome: Result<u8, String> = (|| {
        let state = harness.store().state();
        let snapshot = snapshot_from_state(&state)
            .map_err(|error| format!("startup snapshot failed: {error}"))?;
        let snapshot = trust.redact(&snapshot);
        Ok(run_session(
            &harness,
            &config,
            &resolved_config_path,
            &trust,
            &app_key,
            &snapshot,
            &options,
            streams,
        ))
    })();
    let code = match outcome {
        Ok(code) => code,
        Err(message) => {
            write_error(&stderr, &secrets, &message);
            1
        }
    };
    if let Err(error) = harness.shutdown() {
        write_error(
            &stderr,
            &secrets,
            &format!("shutdown failed: {error}"),
        );
        if code == 0 {
            return 1;
        }
    }
    stdout.flush();
    stderr.flush();
    code
}

fn run_session(
    harness: &Harness,
    config: &ffi::LoadedConfig,
    config_path: &str,
    trust: &BridgeTrustConfig,
    app_key: &str,
    snapshot: &str,
    options: &RunOptions,
    streams: &mut HostStreams,
) -> u8 {
    let stdout = streams.stdout.clone();
    let stderr = streams.stderr.clone();
    let secrets = [config.api_token.as_str(), app_key];
    let tool_definitions: Vec<serde_json::Value> = hue_tools::tool_definitions()
        .into_iter()
        .map(|definition| definition.to_json())
        .collect();
    let tools_json = match serde_json::to_string(&tool_definitions) {
        Ok(tools_json) => tools_json,
        Err(error) => {
            write_error(
                &stderr,
                &secrets,
                &format!("startup failed: could not encode tool definitions: {error}"),
            );
            return 1;
        }
    };
    let build_info_json = serde_json::json!({
        "version": build_info::VERSION,
        "commit": build_info::COMMIT,
    })
    .to_string();
    let redaction_secrets_json = match serde_json::to_string(&[app_key]) {
        Ok(secrets_json) => secrets_json,
        Err(error) => {
            write_error(
                &stderr,
                &secrets,
                &format!("startup failed: could not encode redaction secrets: {error}"),
            );
            return 1;
        }
    };
    let injected = streams.is_injected();
    let io_state = if injected {
        Some(SessionIoState {
            stdin: Mutex::new(streams.take_stdin()),
            stdout: stdout.clone(),
            stderr: stderr.clone(),
            line_buffer: Mutex::new(None),
            is_tty: streams.is_tty(),
        })
    } else {
        None
    };
    let io = if injected {
        Some(ffi::SessionIo {
            read_line: read_line_callback,
            write_output: write_output_callback,
            is_tty: is_tty_callback,
            clear_screen: clear_screen_callback,
        })
    } else {
        None
    };
    let notification_state = harness.scheduler_inbox().map(|inbox| NotificationState {
        inbox,
        secrets: vec![config.api_token.clone(), app_key.to_owned()],
        stderr: stderr.clone(),
        frame: Mutex::new(None),
        wake_fd: AtomicI32::new(-1),
    });
    let external_messages_enabled = notification_state.is_some();
    let context = Box::new(CallbackContext {
        executor: harness.tool_executor(),
        trust: trust.clone(),
        executor_output: Mutex::new(None),
        io: io_state,
        notifications: notification_state,
    });
    let context_pointer = Box::into_raw(context);
    let result = ffi::run_session(&ffi::SessionOptions {
        config_json: &config.json,
        tools_json: &tools_json,
        tool_executor: Some(tool_executor_callback),
        observer_tee: None,
        policy: None,
        user_data: context_pointer.cast(),
        initial_context: snapshot,
        program_label: "hue-harness",
        one_shot_prompt: options.prompt.as_deref(),
        redaction_secrets_json: Some(&redaction_secrets_json),
        io,
        build_info_json: &build_info_json,
        config_path,
        external_message_next: external_messages_enabled
            .then_some(external_message_next_callback),
        external_message_ack: external_messages_enabled
            .then_some(external_message_ack_callback),
        external_message_wake: external_messages_enabled
            .then_some(external_message_wake_callback),
    });
    unsafe { drop(Box::from_raw(context_pointer)) };
    match result {
        Ok(code) => code,
        Err(message) => {
            write_error(
                &stderr,
                &secrets,
                &format!("startup failed: {message}"),
            );
            1
        }
    }
}
