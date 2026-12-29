use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

use serde_json::Value;

pub const LIBHARNESS_STATUS_OK: c_int = 0;

pub const LIBHARNESS_READ_LINE: c_int = 0;
pub const LIBHARNESS_READ_EOF: c_int = 1;
pub const LIBHARNESS_READ_ERROR: c_int = 3;

pub const LIBHARNESS_STREAM_STDOUT: c_int = 0;
pub const LIBHARNESS_STREAM_STDERR: c_int = 1;

#[repr(C)]
struct LibharnessSessionIo {
    read_line: Option<LineReadCallback>,
    write_output: Option<OutputWriteCallback>,
    is_tty: Option<IsTtyCallback>,
    clear_screen: Option<ClearScreenCallback>,
}

#[repr(C)]
struct LibharnessSessionOptions {
    config_json: *const c_char,
    tools_json: *const c_char,
    tool_executor: Option<ToolExecutorCallback>,
    observer_tee: Option<ObserverCallback>,
    policy: Option<PolicyCallback>,
    user_data: *mut c_void,
    initial_context: *const c_char,
    program_label: *const c_char,
    one_shot_prompt: *const c_char,
    redaction_secrets_json: *const c_char,
    io: *const LibharnessSessionIo,
    build_info_json: *const c_char,
    config_path: *const c_char,
    external_message_next: Option<ExternalMessageNextCallback>,
    external_message_ack: Option<ExternalMessageAckCallback>,
    external_message_wake: Option<ExternalMessageWakeCallback>,
}

pub type ToolExecutorCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    tool_name: *const c_char,
    arguments_json: *const c_char,
    out_is_error: *mut c_int,
) -> *const c_char;

pub type ObserverCallback =
    unsafe extern "C" fn(user_data: *mut c_void, event_type: c_int, payload_json: *const c_char);

pub type PolicyCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    tool_call_json: *const c_char,
    out_deny_reason: *mut *const c_char,
) -> c_int;

pub type LineReadCallback =
    unsafe extern "C" fn(user_data: *mut c_void, out_text: *mut *const c_char) -> c_int;

pub type OutputWriteCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    stream: c_int,
    bytes: *const c_char,
    length: usize,
) -> c_int;

pub type IsTtyCallback = unsafe extern "C" fn(user_data: *mut c_void) -> c_int;

pub type ClearScreenCallback = unsafe extern "C" fn(user_data: *mut c_void) -> c_int;

pub type ExternalMessageNextCallback = unsafe extern "C" fn(user_data: *mut c_void) -> *const c_char;

pub type ExternalMessageAckCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    message_id: *const c_char,
) -> c_int;

pub type ExternalMessageWakeCallback =
    unsafe extern "C" fn(user_data: *mut c_void, wake_fd: c_int);

unsafe extern "C" {
    fn libharness_session_run(
        options: *const LibharnessSessionOptions,
        out_exit_code: *mut c_int,
        out_error_json: *mut *mut c_char,
    ) -> c_int;

    fn libharness_config_load(
        app_dir: *const c_char,
        config_path: *const c_char,
        bootstrap: c_int,
        out_config_json: *mut *mut c_char,
        out_error_json: *mut *mut c_char,
    ) -> c_int;

    fn libharness_config_resolve_path(
        app_dir: *const c_char,
        config_path: *const c_char,
        out_path: *mut *mut c_char,
        out_error_json: *mut *mut c_char,
    ) -> c_int;

    fn libharness_string_free(text: *mut c_char);
}

struct OwnedString(*mut c_char);

impl OwnedString {
    fn from_raw(pointer: *mut c_char) -> Option<Self> {
        if pointer.is_null() {
            None
        } else {
            Some(Self(pointer))
        }
    }

    fn take(self) -> Result<String, String> {
        let text = match unsafe { CStr::from_ptr(self.0) }.to_str() {
            Ok(text) => text.to_owned(),
            Err(_) => return Err("libharness returned non-UTF-8 text".to_owned()),
        };
        Ok(text)
    }
}

impl Drop for OwnedString {
    fn drop(&mut self) {
        unsafe { libharness_string_free(self.0) };
    }
}

pub struct LoadedConfig {
    pub json: String,
    pub api_token: String,
}

#[derive(Clone, Copy)]
pub struct SessionIo {
    pub read_line: LineReadCallback,
    pub write_output: OutputWriteCallback,
    pub is_tty: IsTtyCallback,
    pub clear_screen: ClearScreenCallback,
}

pub struct SessionOptions<'a> {
    pub config_json: &'a str,
    pub tools_json: &'a str,
    pub tool_executor: Option<ToolExecutorCallback>,
    pub observer_tee: Option<ObserverCallback>,
    pub policy: Option<PolicyCallback>,
    pub user_data: *mut c_void,
    pub initial_context: &'a str,
    pub program_label: &'a str,
    pub one_shot_prompt: Option<&'a str>,
    pub redaction_secrets_json: Option<&'a str>,
    pub io: Option<SessionIo>,
    pub build_info_json: &'a str,
    pub config_path: &'a str,
    pub external_message_next: Option<ExternalMessageNextCallback>,
    pub external_message_ack: Option<ExternalMessageAckCallback>,
    pub external_message_wake: Option<ExternalMessageWakeCallback>,
}

pub fn load_config(config_path: Option<&str>) -> Result<LoadedConfig, String> {
    let app_dir = CString::new("hue-lights").map_err(|_| "invalid application name".to_owned())?;
    let path_c = match config_path {
        Some(path) => Some(
            CString::new(path).map_err(|_| "config path contains a NUL byte".to_owned())?,
        ),
        None => None,
    };
    let path_pointer = match &path_c {
        Some(path) => path.as_ptr(),
        None => ptr::null(),
    };
    let mut out_config: *mut c_char = ptr::null_mut();
    let mut out_error: *mut c_char = ptr::null_mut();
    let status = unsafe {
        libharness_config_load(
            app_dir.as_ptr(),
            path_pointer,
            1,
            &mut out_config,
            &mut out_error,
        )
    };
    let config = OwnedString::from_raw(out_config);
    let error = OwnedString::from_raw(out_error);
    let Some(config) = config else {
        return Err(error_message(error, status));
    };
    if status != LIBHARNESS_STATUS_OK {
        drop(config);
        return Err(error_message(error, status));
    }
    let json = match config.take() {
        Ok(json) => json,
        Err(message) => return Err(message),
    };
    let document: Value = serde_json::from_str(&json)
        .map_err(|_| "config load returned invalid JSON".to_owned())?;
    let api_token = document
        .get("apiToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok(LoadedConfig { json, api_token })
}

pub fn resolve_config_path(config_path: Option<&str>) -> Result<String, String> {
    let app_dir = CString::new("hue-lights").map_err(|_| "invalid application name".to_owned())?;
    let path_c = match config_path {
        Some(path) => Some(
            CString::new(path).map_err(|_| "config path contains a NUL byte".to_owned())?,
        ),
        None => None,
    };
    let path_pointer = match &path_c {
        Some(path) => path.as_ptr(),
        None => ptr::null(),
    };
    let mut out_path: *mut c_char = ptr::null_mut();
    let mut out_error: *mut c_char = ptr::null_mut();
    let status = unsafe {
        libharness_config_resolve_path(
            app_dir.as_ptr(),
            path_pointer,
            &mut out_path,
            &mut out_error,
        )
    };
    let path = OwnedString::from_raw(out_path);
    let error = OwnedString::from_raw(out_error);
    let Some(path) = path else {
        return Err(error_message(error, status));
    };
    if status != LIBHARNESS_STATUS_OK {
        drop(path);
        return Err(error_message(error, status));
    }
    path.take()
}

pub fn run_session(options: &SessionOptions<'_>) -> Result<u8, String> {
    let config_c = CString::new(options.config_json)
        .map_err(|_| "config JSON contains a NUL byte".to_owned())?;
    let tools_c = CString::new(options.tools_json)
        .map_err(|_| "tool definitions JSON contains a NUL byte".to_owned())?;
    let initial_c = CString::new(options.initial_context)
        .map_err(|_| "initial context contains a NUL byte".to_owned())?;
    let label_c = CString::new(options.program_label)
        .map_err(|_| "program label contains a NUL byte".to_owned())?;
    let prompt_c = match options.one_shot_prompt {
        Some(prompt) => Some(
            CString::new(prompt).map_err(|_| "prompt contains a NUL byte".to_owned())?,
        ),
        None => None,
    };
    let secrets_c = match options.redaction_secrets_json {
        Some(secrets) => Some(
            CString::new(secrets)
                .map_err(|_| "redaction secrets contain a NUL byte".to_owned())?,
        ),
        None => None,
    };
    let build_info_c = CString::new(options.build_info_json)
        .map_err(|_| "build info JSON contains a NUL byte".to_owned())?;
    let config_path_c = CString::new(options.config_path)
        .map_err(|_| "config path contains a NUL byte".to_owned())?;
    let io_struct = options.io.map(|io| LibharnessSessionIo {
        read_line: Some(io.read_line),
        write_output: Some(io.write_output),
        is_tty: Some(io.is_tty),
        clear_screen: Some(io.clear_screen),
    });
    let ffi_options = LibharnessSessionOptions {
        config_json: config_c.as_ptr(),
        tools_json: tools_c.as_ptr(),
        tool_executor: options.tool_executor,
        observer_tee: options.observer_tee,
        policy: options.policy,
        user_data: options.user_data,
        initial_context: initial_c.as_ptr(),
        program_label: label_c.as_ptr(),
        one_shot_prompt: match &prompt_c {
            Some(prompt) => prompt.as_ptr(),
            None => ptr::null(),
        },
        redaction_secrets_json: match &secrets_c {
            Some(secrets) => secrets.as_ptr(),
            None => ptr::null(),
        },
        io: match &io_struct {
            Some(io) => io as *const LibharnessSessionIo,
            None => ptr::null(),
        },
        build_info_json: build_info_c.as_ptr(),
        config_path: config_path_c.as_ptr(),
        external_message_next: options.external_message_next,
        external_message_ack: options.external_message_ack,
        external_message_wake: options.external_message_wake,
    };
    let mut exit_code: c_int = 0;
    let mut error: *mut c_char = ptr::null_mut();
    let status = unsafe { libharness_session_run(&ffi_options, &mut exit_code, &mut error) };
    let error = OwnedString::from_raw(error);
    if status != LIBHARNESS_STATUS_OK {
        return Err(error_message(error, status));
    }
    drop(error);
    Ok(u8::try_from(exit_code).unwrap_or(1))
}

fn error_message(error: Option<OwnedString>, status: c_int) -> String {
    if let Some(error) = error {
        if let Ok(text) = error.take() {
            if let Ok(document) = serde_json::from_str::<Value>(&text) {
                if let Some(message) = document
                    .get("error")
                    .and_then(|value| value.get("message"))
                    .and_then(Value::as_str)
                {
                    return message.to_owned();
                }
            }
        }
    }
    format!("libharness returned error status {status}")
}
