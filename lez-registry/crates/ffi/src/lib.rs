//! C-ABI and JSON-envelope FFI library exposing LEZ Program Registry codecs, PDA derivation, IDL validation, search, and transaction planning.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod api;
mod ffi;

pub use api::{
    constants, decode_clock, decode_entry, decode_header, decode_slot, derive_addresses, parse_idl,
    plan_register, plan_update, search_entries, ApiError, ApiResult,
};
