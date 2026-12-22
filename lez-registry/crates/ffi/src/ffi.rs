use std::{
    ffi::{c_char, CStr, CString},
    panic::{catch_unwind, AssertUnwindSafe},
};

use serde::{de::DeserializeOwned, Serialize};

use crate::api::{
    self, ApiResult, DecodeClockRequest, DecodeHeaderRequest, DecodeRegistryAccountRequest,
    DeriveAddressesRequest, EmptyRequest, ParseIdlRequest, PlanRegisterRequest, PlanUpdateRequest,
    SearchEntriesRequest,
};

#[derive(Serialize)]
struct Envelope {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Envelope {
    fn success(value: serde_json::Value) -> Self {
        Self {
            ok: true,
            value: Some(value),
            error: None,
        }
    }

    fn failure(error: impl Into<String>) -> Self {
        Self {
            ok: false,
            value: None,
            error: Some(error.into()),
        }
    }
}

/// # Safety
/// `request` must be null or point to a live NUL-terminated UTF-8 byte string.
unsafe fn call<T: DeserializeOwned>(
    request: *const c_char,
    operation: fn(T) -> ApiResult,
) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Forwarded from the exported C function's caller contract.
        let text = unsafe { request_text(request) }?;
        let parsed = serde_json::from_str::<T>(&text).map_err(|_| String::from("bad_request"))?;
        operation(parsed).map_err(|e| e.to_string())
    }));

    let envelope = match result {
        Ok(Ok(value)) => Envelope::success(value),
        Ok(Err(error)) => Envelope::failure(error),
        Err(_) => Envelope::failure("backend_error"),
    };
    encode_envelope(&envelope)
}

/// # Safety
/// `request` must be null or point to a live NUL-terminated UTF-8 byte string.
unsafe fn request_text(request: *const c_char) -> Result<String, String> {
    if request.is_null() {
        return Err(String::from("bad_request"));
    }
    // SAFETY: Caller passes a live NUL-terminated UTF-8 string for this call.
    let cstr = unsafe { CStr::from_ptr(request) };
    cstr.to_str()
        .map(String::from)
        .map_err(|_| String::from("bad_request"))
}

fn encode_envelope(envelope: &Envelope) -> *mut c_char {
    let json = serde_json::to_string(envelope)
        .unwrap_or_else(|_| String::from(r#"{"ok":false,"error":"backend_error"}"#));
    match CString::new(json) {
        Ok(value) => value.into_raw(),
        Err(_) => CString::new(r#"{"ok":false,"error":"backend_error"}"#)
            .map_or(std::ptr::null_mut(), CString::into_raw),
    }
}

/// Returns LEZ system actor IDs, validity window, and registry field length limits.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string (e.g. `"{}"`).
#[no_mangle]
pub unsafe extern "C" fn registry_constants(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<EmptyRequest>(request_json, api::constants) }
}

/// Derives deterministic registry entry and slot PDA addresses.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_derive_addresses(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<DeriveAddressesRequest>(request_json, api::derive_addresses) }
}

/// Decodes a `RegistryState::Entry` (or `Slot`) from a `lez_core::get_account_public` read.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_decode_entry(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<DecodeRegistryAccountRequest>(request_json, api::decode_entry) }
}

/// Decodes a `RegistryState::Slot` from a `lez_core::get_account_public` read.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_decode_slot(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<DecodeRegistryAccountRequest>(request_json, api::decode_slot) }
}

/// Decodes a program-loader header (`imageIdHex`, `firstSegment`, `immutable`).
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_decode_header(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<DecodeHeaderRequest>(request_json, api::decode_header) }
}

/// Decodes the on-chain clock actor and computes a recommended timestamp in ms.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_decode_clock(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<DecodeClockRequest>(request_json, api::decode_clock) }
}

/// Validates and parses a SPEL v2 IDL from raw JSON or base64 chunks, checking SHA-256.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_parse_idl(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<ParseIdlRequest>(request_json, api::parse_idl) }
}

/// Filters decoded registry entries client-side (text, author, tag; case-insensitive).
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_search_entries(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<SearchEntriesRequest>(request_json, api::search_entries) }
}

/// Validates fields and builds a Borsh-encoded `Register` transaction plan.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_plan_register(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<PlanRegisterRequest>(request_json, api::plan_register) }
}

/// Validates fields and builds a Borsh-encoded `Update` transaction plan.
///
/// # Safety
/// `request_json` must be null or point to a live NUL-terminated byte string.
#[no_mangle]
pub unsafe extern "C" fn registry_plan_update(request_json: *const c_char) -> *mut c_char {
    // SAFETY: Forwarded from this function's caller contract.
    unsafe { call::<PlanUpdateRequest>(request_json, api::plan_update) }
}

/// Frees a JSON string previously returned by any `registry_*` function.
///
/// # Safety
/// `ptr` must be null or a pointer returned by a `registry_*` function and freed at most once.
#[no_mangle]
pub unsafe extern "C" fn registry_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: Caller returns ownership of a pointer created by `CString::into_raw`.
        unsafe {
            drop(CString::from_raw(ptr));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn call_c(f: unsafe extern "C" fn(*const c_char) -> *mut c_char, req: &str) -> String {
        let c_req = CString::new(req).unwrap();
        let ptr = unsafe { f(c_req.as_ptr()) };
        assert!(!ptr.is_null());
        let out = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { registry_free(ptr) };
        out
    }

    #[test]
    fn c_abi_envelope_and_null_safety() {
        let ok_str = unsafe { call_c(registry_constants, "{}") };
        let ok_json: serde_json::Value = serde_json::from_str(&ok_str).unwrap();
        assert_eq!(ok_json["ok"], true);
        assert!(ok_json["value"]["programLoaderIdHex"].is_string());

        let ptr = unsafe { registry_constants(std::ptr::null()) };
        let err_str = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { registry_free(ptr) };
        let err_json: serde_json::Value = serde_json::from_str(&err_str).unwrap();
        assert_eq!(err_json["ok"], false);
        assert_eq!(err_json["error"], "bad_request");

        unsafe { registry_free(std::ptr::null_mut()) };
    }
}
