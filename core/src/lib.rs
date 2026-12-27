// The high bytes identify HsW. The low byte is the probe ABI revision.
#[no_mangle]
pub extern "C" fn hsw_probe() -> u32 {
    u32::from_be_bytes(*b"HsW\x01")
}

mod java;
pub mod server;
mod settings;

use std::ffi::{c_char, CStr, CString};

/// # Safety
/// Input is a borrowed NUL-terminated UTF-8 JSON string, valid until return.
#[no_mangle]
pub unsafe extern "C" fn hsw_settings(request: *const c_char) -> *mut c_char {
    if request.is_null() {
        return std::ptr::null_mut();
    }
    let bytes = unsafe { CStr::from_ptr(request) }.to_bytes();
    let result = serde_json::from_slice(bytes)
        .map(settings::handle)
        .unwrap_or_else(|_| serde_json::json!({"error":"request"}));
    CString::new(result.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// # Safety
/// Pass only a live result of hsw_settings, exactly once.
#[no_mangle]
pub unsafe extern "C" fn hsw_free(result: *mut c_char) {
    if !result.is_null() {
        drop(unsafe { CString::from_raw(result) });
    }
}
pub mod http;
pub mod install;
pub mod resolve;
