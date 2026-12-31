use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

pub const STATUS_OK: c_int = 0;

#[repr(C)]
pub struct LibmcpServer {
    _private: [u8; 0],
}

pub type ToolExecutorCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    tool_name: *const c_char,
    arguments_json: *const c_char,
    request_metadata_json: *const c_char,
    out_is_error: *mut c_int,
) -> *const c_char;

pub type EventReplayCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    request_json: *const c_char,
    out_result_json: *mut *const c_char,
    out_error_message: *mut *const c_char,
) -> c_int;

#[repr(C)]
pub struct LibmcpServerOptions {
    pub bind_address: *const c_char,
    pub port: u16,
    pub tools_json: *const c_char,
    pub tool_executor: Option<ToolExecutorCallback>,
    pub events_json: *const c_char,
    pub event_replay: Option<EventReplayCallback>,
    pub mdns_service_type: *const c_char,
    pub mdns_instance_name: *const c_char,
    pub mdns_host_name: *const c_char,
    pub mdns_txt_json: *const c_char,
    pub user_data: *mut c_void,
    pub max_concurrent_tool_calls: u32,
    pub shutdown_timeout_ms: u32,
    pub max_request_body_bytes: u64,
}

unsafe extern "C" {
    fn libmcp_server_new(
        options: *const LibmcpServerOptions,
        out_server: *mut *mut LibmcpServer,
        out_error_json: *mut *mut c_char,
    ) -> c_int;
    fn libmcp_server_start(
        server: *mut LibmcpServer,
        out_port: *mut u16,
        out_error_json: *mut *mut c_char,
    ) -> c_int;
    fn libmcp_server_port(
        server: *const LibmcpServer,
        out_port: *mut u16,
        out_error_json: *mut *mut c_char,
    ) -> c_int;
    fn libmcp_server_stop(
        server: *mut LibmcpServer,
        out_error_json: *mut *mut c_char,
    ) -> c_int;
    fn libmcp_server_publish_event(
        server: *mut LibmcpServer,
        record_json: *const c_char,
        out_error_json: *mut *mut c_char,
    ) -> c_int;
    fn libmcp_server_free(server: *mut LibmcpServer);
    fn libmcp_string_free(text: *mut c_char);
}

struct OwnedError {
    pointer: *mut c_char,
}

impl OwnedError {
    fn new() -> Self {
        Self {
            pointer: ptr::null_mut(),
        }
    }

    unsafe fn take(&mut self) -> Option<String> {
        if self.pointer.is_null() {
            return None;
        }
        let pointer = self.pointer;
        self.pointer = ptr::null_mut();
        let text = unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .ok()
            .map(str::to_owned);
        unsafe { libmcp_string_free(pointer) };
        text
    }
}

impl Drop for OwnedError {
    fn drop(&mut self) {
        if !self.pointer.is_null() {
            unsafe { libmcp_string_free(self.pointer) };
        }
    }
}

fn status_error(status: c_int, error: Option<String>) -> String {
    let message = error
        .and_then(|text| {
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("error")
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .or(Some(text))
        })
        .unwrap_or_else(|| format!("libmcp status {status}"));
    message
}

pub struct LibmcpInstance {
    pointer: *mut LibmcpServer,
    stopped: AtomicBool,
}

unsafe impl Send for LibmcpInstance {}

unsafe impl Sync for LibmcpInstance {}

impl LibmcpInstance {
    pub fn new(options: &LibmcpServerOptions) -> Result<Self, String> {
        let mut pointer = ptr::null_mut();
        let mut error = OwnedError::new();
        let status = unsafe {
            libmcp_server_new(options, &mut pointer, &mut error.pointer)
        };
        let error = unsafe { error.take() };
        if status != STATUS_OK || pointer.is_null() {
            return Err(status_error(status, error));
        }
        Ok(Self {
            pointer,
            stopped: AtomicBool::new(false),
        })
    }

    pub fn start(&self) -> Result<u16, String> {
        let mut port = 0_u16;
        let mut error = OwnedError::new();
        let status = unsafe { libmcp_server_start(self.pointer, &mut port, &mut error.pointer) };
        let error = unsafe { error.take() };
        if status != STATUS_OK {
            return Err(status_error(status, error));
        }
        Ok(port)
    }

    pub fn port(&self) -> Result<u16, String> {
        let mut port = 0_u16;
        let mut error = OwnedError::new();
        let status = unsafe { libmcp_server_port(self.pointer, &mut port, &mut error.pointer) };
        let error = unsafe { error.take() };
        if status != STATUS_OK {
            return Err(status_error(status, error));
        }
        Ok(port)
    }

    pub fn stop(&self) -> Result<(), String> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut error = OwnedError::new();
        let status = unsafe { libmcp_server_stop(self.pointer, &mut error.pointer) };
        let error = unsafe { error.take() };
        if status != STATUS_OK {
            return Err(status_error(status, error));
        }
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn publish_event(&self, record_json: &str) -> Result<(), String> {
        let record = CString::new(record_json)
            .map_err(|_| "event record contains an interior NUL byte".to_owned())?;
        let mut error = OwnedError::new();
        let status = unsafe {
            libmcp_server_publish_event(self.pointer, record.as_ptr(), &mut error.pointer)
        };
        let error = unsafe { error.take() };
        if status != STATUS_OK {
            return Err(status_error(status, error));
        }
        Ok(())
    }
}

impl Drop for LibmcpInstance {
    fn drop(&mut self) {
        if self.pointer.is_null() {
            return;
        }
        let _ = self.stop();
        unsafe { libmcp_server_free(self.pointer) };
        self.pointer = ptr::null_mut();
    }
}
