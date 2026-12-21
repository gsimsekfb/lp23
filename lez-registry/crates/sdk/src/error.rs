//! SDK error types.

use lee_core::account::AccountId;
use thiserror::Error;

/// Error returned by the LEZ Program Registry SDK.
#[derive(Debug, Error)]
pub enum SdkError {
    #[error("sequencer RPC error: {0}")]
    Rpc(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("decode error: {0}")]
    Decode(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("invalid IDL: {0}")]
    InvalidIdl(String),

    #[error("wallet error: {0}")]
    Wallet(String),

    #[error("transaction refused in simulation: {0}")]
    TxRefused(String),

    #[error("transaction {tx_hash} reverted in block {block_id}: {reason}")]
    TxReverted {
        tx_hash: String,
        block_id: u64,
        reason: String,
    },

    #[error("program {0} is not deployed (missing program-loader header)")]
    ProgramNotDeployed(AccountId),

    #[error("registry entry not found for program {0}")]
    EntryNotFound(AccountId),

    #[error("source verification failed: {0}")]
    Verify(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<registry_core::Error> for SdkError {
    fn from(err: registry_core::Error) -> Self {
        Self::Validation(err.to_string())
    }
}

/// Convenience result alias for SDK operations.
pub type Result<T> = std::result::Result<T, SdkError>;
