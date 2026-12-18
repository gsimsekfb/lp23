//! Shared types for the LEZ program registry (guest, SDK, CLI).
//! Wire format is Borsh. Append-only: never reorder enum variants or fields.

pub mod error;
pub mod limits;
pub mod seeds;
pub mod types;

pub use error::Error;
pub use types::*;
