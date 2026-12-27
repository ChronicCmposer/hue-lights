use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;

use serde_json::Value;

pub const LIBHARNESS_STATUS_OK: c_int = 0;

#[repr(C)]
struct LibharnessAgentOptions {
    config_json: *const c_char,
    tools_json: *const c_char,
    tool_executor: Option<ToolExecutorCallback>,
    observer: Option<ObserverCallback>,
    policy: Option<PolicyCallback>,
    user_data: *mut c_void,
    initial_context: *const c_char,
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

#[repr(C)]
struct LibharnessAgent {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn libharness_agent_new(
        options: *const LibharnessAgentOptions,
        out_agent: *mut *mut LibharnessAgent,
        out_error_json: *mut *mut c_char,
    ) -> c_int;

    fn libharness_agent_run_turn(
        agent: *mut LibharnessAgent,
        user_content: *const c_char,
        out_report_json: *mut *mut c_char,
        out_error_json: *mut *mut c_char,
    ) -> c_int;

    fn libharness_config_load(
        app_dir: *const c_char,
        config_path: *const c_char,
        bootstrap: c_int,
        out_config_json: *mut *mut c_char,
        out_error_json: *mut *mut c_char,
    ) -> c_int;

    fn libharness_agent_free(agent: *mut LibharnessAgent);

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

pub struct AgentOptions<'a> {
    pub config_json: &'a str,
    pub tools_json: &'a str,
    pub initial_context: &'a str,
    pub tool_executor: Option<ToolExecutorCallback>,
    pub observer: Option<ObserverCallback>,
    pub user_data: *mut c_void,
}

pub struct AgentHandle {
    pointer: *mut LibharnessAgent,
}

impl AgentHandle {
    pub fn run_turn(&mut self, content: &str) -> Result<String, String> {
        let content_c = CString::new(content)
            .map_err(|_| "prompt contains a NUL byte".to_owned())?;
        let mut report: *mut c_char = ptr::null_mut();
        let mut error: *mut c_char = ptr::null_mut();
        let status = unsafe {
            libharness_agent_run_turn(
                self.pointer,
                content_c.as_ptr(),
                &mut report,
                &mut error,
            )
        };
        let report = OwnedString::from_raw(report);
        let error = OwnedString::from_raw(error);
        if status != LIBHARNESS_STATUS_OK {
            return Err(error_message(error, status));
        }
        match report {
            Some(report) => report
                .take()
                .map_err(|_| "libharness returned a non-UTF-8 report".to_owned()),
            None => Err(error_message(error, status)),
        }
    }
}

impl Drop for AgentHandle {
    fn drop(&mut self) {
        if !self.pointer.is_null() {
            unsafe { libharness_agent_free(self.pointer) };
        }
    }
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

pub fn create_agent(options: &AgentOptions<'_>) -> Result<AgentHandle, String> {
    let config_c = CString::new(options.config_json)
        .map_err(|_| "config JSON contains a NUL byte".to_owned())?;
    let tools_c = CString::new(options.tools_json)
        .map_err(|_| "tool definitions JSON contains a NUL byte".to_owned())?;
    let initial_c = CString::new(options.initial_context)
        .map_err(|_| "initial context contains a NUL byte".to_owned())?;
    let ffi_options = LibharnessAgentOptions {
        config_json: config_c.as_ptr(),
        tools_json: tools_c.as_ptr(),
        tool_executor: options.tool_executor,
        observer: options.observer,
        policy: None,
        user_data: options.user_data,
        initial_context: initial_c.as_ptr(),
    };
    let mut agent: *mut LibharnessAgent = ptr::null_mut();
    let mut error: *mut c_char = ptr::null_mut();
    let status = unsafe { libharness_agent_new(&ffi_options, &mut agent, &mut error) };
    let error = OwnedString::from_raw(error);
    if status != LIBHARNESS_STATUS_OK {
        if !agent.is_null() {
            unsafe { libharness_agent_free(agent) };
        }
        return Err(error_message(error, status));
    }
    if agent.is_null() {
        return Err(error_message(error, status));
    }
    Ok(AgentHandle { pointer: agent })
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
