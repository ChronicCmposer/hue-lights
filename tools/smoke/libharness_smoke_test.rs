use std::ffi::{CStr, c_void};
use std::os::raw::{c_char, c_int};

unsafe extern "C" {
    fn libharness_build_info() -> *mut c_char;
    fn libharness_session_run(
        options: *const c_void,
        out_exit_code: *mut c_int,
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
            text.contains("\"version\":\"0.3.36\""),
            "build info missing pinned version: {text}"
        );
        assert!(
            text.contains("\"commit\":\"7cb1f28a4b77e1127f895e9d808c3d52f51d6021\""),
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
