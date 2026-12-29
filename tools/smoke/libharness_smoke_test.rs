use std::ffi::{CStr, CString, c_void};
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

unsafe extern "C" {
    fn libharness_build_info() -> *mut c_char;
    fn libharness_session_run(
        options: *const c_void,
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

const LIBHARNESS_STATUS_OK: c_int = 0;
const LIBHARNESS_STATUS_CONFIG: c_int = 2;

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "libharness-smoke-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn build_info_returns_pinned_version_and_commit() {
    unsafe {
        let info = libharness_build_info();
        assert!(!info.is_null(), "libharness_build_info returned null");
        let text = CStr::from_ptr(info)
            .to_str()
            .expect("build info must be utf-8")
            .to_owned();
        libharness_string_free(info);
        assert!(
            text.contains("\"version\":\"0.3.38\""),
            "build info missing pinned version: {text}"
        );
        assert!(
            text.contains("\"commit\":\"86bd41684f2527d065a7dcd8245d7c1d41f70f36\""),
            "build info missing pinned commit: {text}"
        );
    }
}

#[test]
fn session_run_symbol_is_linked() {
    let symbol: unsafe extern "C" fn(*const c_void, *mut c_int, *mut *mut c_char) -> c_int =
        libharness_session_run;
    assert!(symbol as usize != 0);
}

#[test]
fn config_resolve_path_symbol_is_linked() {
    let symbol: unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        *mut *mut c_char,
        *mut *mut c_char,
    ) -> c_int = libharness_config_resolve_path;
    assert!(symbol as usize != 0);
}

#[test]
fn string_free_accepts_null() {
    unsafe {
        libharness_string_free(std::ptr::null_mut());
    }
}

fn take_string(pointer: *mut c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    let text = unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .map(str::to_owned)
        .ok();
    unsafe { libharness_string_free(pointer) };
    text
}

fn load_config(config_path: &Path) -> (c_int, Option<String>, Option<String>) {
    let app_dir = CString::new("hue-lights").expect("app dir");
    let path = CString::new(config_path.to_str().expect("utf-8 path")).expect("config path");
    let mut config: *mut c_char = std::ptr::null_mut();
    let mut error: *mut c_char = std::ptr::null_mut();
    let status = unsafe {
        libharness_config_load(
            app_dir.as_ptr(),
            path.as_ptr(),
            0,
            &mut config,
            &mut error,
        )
    };
    (status, take_string(config), take_string(error))
}

#[test]
fn config_load_accepts_notification_color() {
    let dir = TempDir::new("notification-color");
    let path = dir.path().join("config.json");
    std::fs::write(
        &path,
        "{\"apiToken\":\"smoke-token\",\"baseUrl\":\"https://127.0.0.1:8443\",\"notificationColor\":\"#123456\"}",
    )
    .expect("write config");
    let (status, config, error) = load_config(&path);
    assert_eq!(status, LIBHARNESS_STATUS_OK, "{error:?}");
    let config = config.expect("config JSON");
    assert!(
        config.contains("\"notificationColor\": \"#123456\""),
        "{config}"
    );
}

#[test]
fn config_load_rejects_invalid_notification_color() {
    let dir = TempDir::new("invalid-notification-color");
    let path = dir.path().join("config.json");
    std::fs::write(
        &path,
        "{\"apiToken\":\"smoke-token\",\"baseUrl\":\"https://127.0.0.1:8443\",\"notificationColor\":\"#12345\"}",
    )
    .expect("write config");
    let (status, config, error) = load_config(&path);
    assert_eq!(status, LIBHARNESS_STATUS_CONFIG);
    assert!(config.is_none());
    let error = error.expect("error JSON");
    assert!(error.contains("notificationColor"), "{error}");
}
