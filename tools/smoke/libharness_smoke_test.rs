use std::ffi::CStr;
use std::os::raw::c_char;

unsafe extern "C" {
    fn libharness_build_info() -> *mut c_char;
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
            text.contains("\"version\":\"0.3.28\""),
            "build info missing pinned version: {text}"
        );
        assert!(
            text.contains("\"commit\":\"83e920457004fb8cab8c2e99d3c8cd8a69bd3dbd\""),
            "build info missing pinned commit: {text}"
        );
    }
}

#[test]
fn string_free_accepts_null() {
    unsafe {
        libharness_string_free(std::ptr::null_mut());
    }
}
