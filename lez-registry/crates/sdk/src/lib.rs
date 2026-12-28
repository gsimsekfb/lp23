//! Rust SDK for the LEZ Program Registry (LP-0023).
//!
//! ## Network dependencies
//! This crate sends **no telemetry or analytics**. It communicates only with:
//! 1. The configured LEZ sequencer JSON-RPC endpoint (`LEZ_SEQUENCER_URL` / `connect(..., sequencer_url, ...)`).
//! 2. The configured Logos Storage REST node (`LOGOS_STORAGE_URL` / `connect(..., storage_url)`).
//! 3. Only during explicit local source verification (`verify`) if `code_cid` is absent/unreachable
//!    and git fallback is enabled: the entry's recorded `source_url`.

pub mod address;
pub mod client;
pub mod error;
pub mod rpc;
pub mod search;
pub mod storage;
pub mod tx;
pub mod verify;

pub use address::{
    dep_pda, dep_seed, hash32_to_hex, parse_account_id, parse_hash32_hex, program_id_to_hash32,
    slot_pda, slot_seed, tp_pda, tp_seed, RegistryAddresses,
};
pub use client::{IdlStatus, IdlUnavailableReason, RegistryClient, ResolvedEntry, ResolvedProgram};
pub use common::HashType;
pub use error::{Result, SdkError};
pub use lee_core::account::AccountId;
pub use registry_core::{
    BuildConfig, Entry, Fields, Hash32, Kind, Message, RegistryState, SlotState,
};
pub use rpc::{
    read_clock, read_program_header, recommended_timestamp_ms, ProgramHeaderInfo,
    SequencerHttpClient, SequencerRpc,
};
pub use search::{filter_entries, filter_third_party_entries, SearchQuery};
pub use spel_framework_core::idl::SpelIdl;
pub use storage::{
    publish_idl, publish_source, publish_source_archive, sha256_bytes, validate_cid, LocalDir,
    LogosStorageRest, PublishedArtifact, StorageClient, MAX_IDL_BYTES, MAX_SOURCE_ARCHIVE_BYTES,
};
pub use tx::{
    build_register_mentions, build_update_mentions, encode_register, encode_update, entry_pda_for,
    open_wallet_from_env, open_wallet_with_client, LezWallet, RegisterReceipt, UpdateReceipt,
};
pub use verify::{
    compute_image_id, extract_tar_gz_safe, validate_build_config, verify_entry,
    BuildConfigSnapshot, SourceOrigin, VerificationResult, VerifiedRecord, VerifiedStore,
    VerifyOptions,
};
