mod args;
mod ffi;
mod output;
mod snapshot;
mod state_path;

use std::ffi::{CStr, CString};
use std::future::Future;
use std::io::BufRead;
use std::os::raw::{c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use hue_harness::{
    FileStateLogger, Harness, HarnessOptions, HostObserver, StateUpdateLogger, TextStreamSink,
    ToolLogEvent, ToolLogSink, resolve_startup_with_discovery,
};
use hue_tools::HueBackend;
use libhue::{BridgeEndpoint, BridgeTrustConfig, HueError, discover_bridge};

pub use args::{CliError, Command, RunOptions, USAGE, help_text, parse_args, version_text};
pub use output::{HostStreams, SharedWriter};
pub use snapshot::{build_snapshot, snapshot_from_state};
pub use state_path::{
    APP_DIR, STATE_LOG_ENV, STATE_LOG_FILE, resolve_state_log_path,
};

mod build_info {
    include!(env!("HOST_BUILD_INFO_RS"));
}

const TOOL_ERROR_BYTES: &[u8] =
    b"{\"ok\":false,\"error\":{\"category\":\"internal\",\"message\":\"tool execution failed\"}}\0";

struct TurnTextState {
    wrote_text: bool,
    ends_with_newline: bool,
}

struct TurnTextSink {
    output: SharedWriter,
    state: Mutex<TurnTextState>,
}

impl TurnTextSink {
    fn new(output: SharedWriter) -> Self {
        Self {
            output,
            state: Mutex::new(TurnTextState {
                wrote_text: false,
                ends_with_newline: false,
            }),
        }
    }

    fn begin_turn(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.wrote_text = false;
        state.ends_with_newline = false;
    }

    fn finish_turn(&self) {
        let needs_newline = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.wrote_text && !state.ends_with_newline
        };
        if needs_newline {
            self.output.write_str("\n");
        }
        self.output.flush();
    }
}

impl TextStreamSink for TurnTextSink {
    fn text_delta(&self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.output.write_str(delta);
        self.output.flush();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.wrote_text = true;
        state.ends_with_newline = delta.ends_with('\n');
    }

    fn reasoning_delta(&self, _delta: &str) {}
}

struct HostToolLogSink {
    stderr: SharedWriter,
}

impl HostToolLogSink {
    fn new(stderr: SharedWriter) -> Self {
        Self { stderr }
    }
}

impl ToolLogSink for HostToolLogSink {
    fn tool_event(&self, event: &ToolLogEvent) {
        let (status, name) = match event {
            ToolLogEvent::Started { name, .. } => ("started", name.as_str()),
            ToolLogEvent::Finished { name, is_error, .. } => {
                if *is_error {
                    ("finished (error)", name.as_str())
                } else {
                    ("finished", name.as_str())
                }
            }
        };
        let safe_name: String = name
            .chars()
            .map(|character| if character.is_control() { '?' } else { character })
            .collect();
        self.stderr
            .write_str(&format!("hue-harness: tool {safe_name} {status}\n"));
        self.stderr.flush();
    }
}

struct CallbackContext {
    backend: Arc<dyn HueBackend>,
    trust: BridgeTrustConfig,
    observer: HostObserver,
    executor_output: Mutex<Option<CString>>,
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
        let tool_outcome = hue_tools::execute_tool_json(context.backend.as_ref(), name, arguments);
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

unsafe extern "C" fn observer_callback(
    user_data: *mut c_void,
    event_type: c_int,
    payload_json: *const c_char,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if user_data.is_null() || payload_json.is_null() {
            return;
        }
        let context = unsafe { &*(user_data as *const CallbackContext) };
        let payload = match unsafe { CStr::from_ptr(payload_json) }.to_str() {
            Ok(payload) => payload,
            Err(_) => return,
        };
        let _ = context.observer.handle_event(event_type, payload);
    }));
}

fn redact(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

fn write_error(stderr: &SharedWriter, secret: &str, message: &str) {
    let safe = redact(message, secret);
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
    let stdin: &mut dyn BufRead = &mut *streams.stdin;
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
    let config = match ffi::load_config(options.config_path.as_deref()) {
        Ok(config) => config,
        Err(message) => {
            write_error(&stderr, "", &format!("startup failed: {message}"));
            return 1;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            write_error(
                &stderr,
                &config.api_token,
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
                &config.api_token,
                &format!("startup failed: {error}"),
            );
            return 1;
        }
    };
    let (endpoint, trust) = resolution.into_parts();
    let log_path = match resolve_state_log_path(env) {
        Ok(path) => path,
        Err(message) => {
            write_error(&stderr, &config.api_token, &format!("startup failed: {message}"));
            return 1;
        }
    };
    let logger: Arc<dyn StateUpdateLogger> = match FileStateLogger::open(&log_path) {
        Ok(logger) => Arc::new(logger),
        Err(error) => {
            write_error(
                &stderr,
                &config.api_token,
                &format!("startup failed: {error}"),
            );
            return 1;
        }
    };
    let harness = match Harness::start(
        HarnessOptions::new(endpoint, trust.clone()).with_logger(logger),
    ) {
        Ok(harness) => harness,
        Err(error) => {
            write_error(
                &stderr,
                &config.api_token,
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
            &trust,
            &snapshot,
            &options,
            stdin,
            &stdout,
            &stderr,
        ))
    })();
    let code = match outcome {
        Ok(code) => code,
        Err(message) => {
            write_error(&stderr, &config.api_token, &message);
            1
        }
    };
    if let Err(error) = harness.shutdown() {
        write_error(
            &stderr,
            &config.api_token,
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
    trust: &BridgeTrustConfig,
    snapshot: &str,
    options: &RunOptions,
    stdin: &mut dyn BufRead,
    stdout: &SharedWriter,
    stderr: &SharedWriter,
) -> u8 {
    let tool_definitions: Vec<serde_json::Value> = hue_tools::tool_definitions()
        .into_iter()
        .map(|definition| definition.to_json())
        .collect();
    let tools_json = match serde_json::to_string(&tool_definitions) {
        Ok(tools_json) => tools_json,
        Err(error) => {
            write_error(
                stderr,
                &config.api_token,
                &format!("startup failed: could not encode tool definitions: {error}"),
            );
            return 1;
        }
    };
    let text_sink = Arc::new(TurnTextSink::new(stdout.clone()));
    let tool_sink = Arc::new(HostToolLogSink::new(stderr.clone()));
    let observer = HostObserver::new(
        trust.clone(),
        Some(config.api_token.clone()),
        text_sink.clone(),
        tool_sink,
    );
    let context = Box::new(CallbackContext {
        backend: harness.backend(),
        trust: trust.clone(),
        observer,
        executor_output: Mutex::new(None),
    });
    let context_pointer = Box::into_raw(context);
    let agent_options = ffi::AgentOptions {
        config_json: &config.json,
        tools_json: &tools_json,
        initial_context: snapshot,
        tool_executor: Some(tool_executor_callback),
        observer: Some(observer_callback),
        user_data: context_pointer.cast(),
    };
    let mut agent = match ffi::create_agent(&agent_options) {
        Ok(agent) => agent,
        Err(message) => {
            unsafe { drop(Box::from_raw(context_pointer)) };
            write_error(
                stderr,
                &config.api_token,
                &format!("startup failed: {message}"),
            );
            return 1;
        }
    };
    let code = run_input_loop(
        &mut agent,
        &text_sink,
        options,
        stdin,
        stderr,
        &config.api_token,
    );
    drop(agent);
    unsafe { drop(Box::from_raw(context_pointer)) };
    code
}

fn run_input_loop(
    agent: &mut ffi::AgentHandle,
    text_sink: &Arc<TurnTextSink>,
    options: &RunOptions,
    stdin: &mut dyn BufRead,
    stderr: &SharedWriter,
    secret: &str,
) -> u8 {
    if let Some(prompt) = &options.prompt {
        return match execute_turn(agent, text_sink, prompt, stderr, secret) {
            Ok(()) => 0,
            Err(()) => 1,
        };
    }
    let mut line = String::new();
    loop {
        line.clear();
        let read = match stdin.read_line(&mut line) {
            Ok(read) => read,
            Err(error) => {
                write_error(stderr, secret, &format!("failed to read input: {error}"));
                return 1;
            }
        };
        if read == 0 {
            return 0;
        }
        let content = line.trim_end_matches(['\n', '\r']);
        let command = content.trim();
        if command.is_empty() {
            continue;
        }
        if command == "/exit" || command == "/quit" {
            return 0;
        }
        let _ = execute_turn(agent, text_sink, content, stderr, secret);
    }
}

fn execute_turn(
    agent: &mut ffi::AgentHandle,
    text_sink: &Arc<TurnTextSink>,
    content: &str,
    stderr: &SharedWriter,
    secret: &str,
) -> Result<(), ()> {
    text_sink.begin_turn();
    let result = agent.run_turn(content);
    text_sink.finish_turn();
    match result {
        Ok(_report) => Ok(()),
        Err(message) => {
            write_error(stderr, secret, &format!("turn failed: {message}"));
            Err(())
        }
    }
}
