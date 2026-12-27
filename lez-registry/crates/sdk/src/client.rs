//! High-level registry client: resolve, list, search, slot scanning, and verification.

use std::{
    fmt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use futures::{stream, StreamExt};
use lee_core::account::{AccountId, Actor};
use registry_core::{Entry, RegistryState};
use serde::{Deserialize, Serialize};
use spel_framework_core::idl::SpelIdl;

use crate::{
    address::{hash32_to_hex, RegistryAddresses},
    error::{Result, SdkError},
    rpc::{
        read_clock, read_program_header, recommended_timestamp_ms, ProgramHeaderInfo,
        SequencerHttpClient, SequencerRpc,
    },
    search::{filter_entries, filter_third_party_entries, SearchQuery},
    storage::{sha256_bytes, LogosStorageRest, StorageClient},
    verify::{verify_entry, VerificationResult, VerifiedRecord, VerifiedStore, VerifyOptions},
};

const SCAN_BATCH_SIZE: usize = 16;

/// Reason an IDL could not be resolved during [`RegistryClient::resolve`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum IdlUnavailableReason {
    NoEntry,
    MissingCid,
    FetchFailed(String),
    HashMismatch { expected: String, actual: String },
    InvalidUtf8(String),
    ParseFailed(String),
}

impl fmt::Display for IdlUnavailableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoEntry => write!(f, "no registry entry"),
            Self::MissingCid => write!(f, "entry has no idl_cid"),
            Self::FetchFailed(e) => write!(f, "storage fetch failed: {e}"),
            Self::HashMismatch { expected, actual } => {
                write!(f, "IDL sha256 mismatch (expected {expected}, got {actual})")
            }
            Self::InvalidUtf8(e) => write!(f, "IDL is not valid UTF-8: {e}"),
            Self::ParseFailed(e) => write!(f, "IDL failed to parse: {e}"),
        }
    }
}

/// Resolution status of a program's SPEL IDL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IdlStatus {
    Available { raw_json: String, idl: SpelIdl },
    Unavailable { reason: IdlUnavailableReason },
}

impl IdlStatus {
    #[must_use]
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    #[must_use]
    pub fn idl(&self) -> Option<&SpelIdl> {
        match self {
            Self::Available { idl, .. } => Some(idl),
            Self::Unavailable { .. } => None,
        }
    }
}

/// Combined view returned by [`RegistryClient::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProgram {
    pub program_id: AccountId,
    pub header: Option<ProgramHeaderInfo>,
    pub deployer_entry: Option<Entry>,
    pub idl: IdlStatus,
    pub local_verification: Option<VerifiedRecord>,
}

/// View returned by [`RegistryClient::resolve_entry`] for a specific entry (deployer or third-party).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEntry {
    pub program_id: AccountId,
    pub header: Option<ProgramHeaderInfo>,
    pub entry: Entry,
    pub idl: IdlStatus,
    pub local_verification: Option<VerifiedRecord>,
}

/// Client for reading, resolving, searching, registering, updating, and verifying
/// LEZ Program Registry entries.
#[derive(Debug, Clone)]
pub struct RegistryClient<R, S> {
    registry_id: AccountId,
    rpc: R,
    storage: S,
    verified_store_path: Option<PathBuf>,
}

impl RegistryClient<SequencerHttpClient, LogosStorageRest> {
    /// Connects to a LEZ sequencer HTTP RPC endpoint and a Logos Storage REST endpoint.
    pub fn connect(registry_id: AccountId, sequencer_url: &str, storage_url: &str) -> Result<Self> {
        let rpc = SequencerHttpClient::new(sequencer_url)?;
        let storage = LogosStorageRest::new(storage_url)?;
        Ok(Self::new(registry_id, rpc, storage))
    }
}

impl<R, S> RegistryClient<R, S> {
    /// Constructs a client from custom [`SequencerRpc`] and [`StorageClient`] implementations.
    #[must_use]
    pub fn new(registry_id: AccountId, rpc: R, storage: S) -> Self {
        Self {
            registry_id,
            rpc,
            storage,
            verified_store_path: None,
        }
    }

    /// Overrides the local `verified.json` path used by [`Self::resolve`] and [`Self::verify`].
    #[must_use]
    pub fn with_verified_store(mut self, path: impl Into<PathBuf>) -> Self {
        self.verified_store_path = Some(path.into());
        self
    }

    #[must_use]
    pub const fn registry_id(&self) -> AccountId {
        self.registry_id
    }

    #[must_use]
    pub const fn addresses(&self) -> RegistryAddresses {
        RegistryAddresses::new(self.registry_id)
    }

    #[must_use]
    pub const fn rpc(&self) -> &R {
        &self.rpc
    }

    #[must_use]
    pub const fn storage(&self) -> &S {
        &self.storage
    }
}

fn slot_batch(cursor: u64, batch_size: u64) -> (Vec<u64>, Option<u64>) {
    let last = cursor.saturating_add(batch_size.saturating_sub(1));
    let slots: Vec<u64> = (cursor..=last).collect();
    let next = last.checked_add(1);
    (slots, next)
}

fn decode_registry_state(bytes: &[u8]) -> Result<RegistryState> {
    borsh::from_slice::<RegistryState>(bytes)
        .map_err(|e| SdkError::Decode(format!("invalid RegistryState Borsh bytes: {e}")))
}

impl<R: SequencerRpc, S: StorageClient> RegistryClient<R, S> {
    /// Reads the program-loader header for `program_id`.
    pub async fn get_header(&self, program_id: AccountId) -> Result<Option<ProgramHeaderInfo>> {
        read_program_header(&self.rpc, program_id).await
    }

    /// Reads and decodes a `RegistryState::Entry` at `address`.
    pub async fn get_entry_at(&self, address: AccountId) -> Result<Option<Entry>> {
        let Some(bytes) = self
            .rpc
            .get_actor_state(Actor::new(address, self.registry_id))
            .await?
        else {
            return Ok(None);
        };
        match decode_registry_state(&bytes)? {
            RegistryState::Entry(entry) => Ok(Some(entry)),
            RegistryState::Slot(_) => Err(SdkError::Decode(format!(
                "expected Entry state at {address}, found Slot"
            ))),
        }
    }

    /// Reads the canonical deployer entry for `program_id`, if registered.
    pub async fn get_deployer_entry(&self, program_id: AccountId) -> Result<Option<Entry>> {
        let addr = self.addresses().deployer_entry(&program_id);
        self.get_entry_at(addr).await
    }

    /// Reads a third-party entry for `(program_id, author)`, if registered.
    pub async fn get_third_party_entry(
        &self,
        program_id: AccountId,
        author: AccountId,
    ) -> Result<Option<Entry>> {
        let addr = self.addresses().third_party_entry(&program_id, &author);
        self.get_entry_at(addr).await
    }

    /// Reads slot `n` and returns the referenced entry PDA address if occupied.
    pub async fn get_slot(&self, slot: u64) -> Result<Option<AccountId>> {
        let addr = self.addresses().slot(slot);
        let Some(bytes) = self
            .rpc
            .get_actor_state(Actor::new(addr, self.registry_id))
            .await?
        else {
            return Ok(None);
        };
        match decode_registry_state(&bytes)? {
            RegistryState::Slot(slot_state) => Ok(Some(slot_state.entry_address)),
            RegistryState::Entry(_) => Err(SdkError::Decode(format!(
                "expected Slot state at {addr}, found Entry"
            ))),
        }
    }

    /// Finds the first unoccupied enumeration slot starting from `0`.
    pub async fn find_next_empty_slot(&self) -> Result<u64> {
        self.find_next_empty_slot_from(0).await
    }

    /// Finds the first unoccupied enumeration slot starting from `start`.
    pub async fn find_next_empty_slot_from(&self, start: u64) -> Result<u64> {
        let mut cursor = start;
        loop {
            let (slots, next_cursor) = slot_batch(cursor, SCAN_BATCH_SIZE as u64);
            let results = stream::iter(slots.iter().copied().map(|s| async move {
                let occupied = self.get_slot(s).await?.is_some();
                Ok::<(u64, bool), SdkError>((s, occupied))
            }))
            .buffered(SCAN_BATCH_SIZE)
            .collect::<Vec<_>>()
            .await;

            for res in results {
                let (s, occupied) = res?;
                if !occupied {
                    return Ok(s);
                }
            }
            match next_cursor {
                Some(next) => cursor = next,
                None => return Err(SdkError::Validation("slot space exhausted".into())),
            }
        }
    }

    /// Reads the on-chain clock and computes a safe transaction timestamp inside `[ts, ts + 10m)`.
    pub async fn current_timestamp_ms(&self) -> Result<u64> {
        let clock = read_clock(&self.rpc).await?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        Ok(recommended_timestamp_ms(clock, now_ms))
    }

    /// Fetches and validates the IDL for `entry`, degrading gracefully to
    /// [`IdlStatus::Unavailable`] on missing CID, network errors, hash mismatch, or parse failure.
    pub async fn fetch_idl_for_entry(&self, entry: &Entry) -> IdlStatus {
        let cid = entry.fields.idl_cid.trim();
        if cid.is_empty() {
            return IdlStatus::Unavailable {
                reason: IdlUnavailableReason::MissingCid,
            };
        }

        let bytes = match self
            .storage
            .download_bounded(cid, crate::storage::MAX_IDL_BYTES)
            .await
        {
            Ok(b) => b,
            Err(e) => {
                return IdlStatus::Unavailable {
                    reason: IdlUnavailableReason::FetchFailed(e.to_string()),
                };
            }
        };

        if entry.fields.idl_sha256 != [0u8; 32] {
            let actual = sha256_bytes(&bytes);
            if actual != entry.fields.idl_sha256 {
                return IdlStatus::Unavailable {
                    reason: IdlUnavailableReason::HashMismatch {
                        expected: hash32_to_hex(&entry.fields.idl_sha256),
                        actual: hash32_to_hex(&actual),
                    },
                };
            }
        }

        let raw_json = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                return IdlStatus::Unavailable {
                    reason: IdlUnavailableReason::InvalidUtf8(e.to_string()),
                };
            }
        };

        match SpelIdl::from_json(&raw_json) {
            Ok(idl) => IdlStatus::Available { raw_json, idl },
            Err(e) => IdlStatus::Unavailable {
                reason: IdlUnavailableReason::ParseFailed(e),
            },
        }
    }

    fn lookup_local_verification(
        &self,
        program_id: AccountId,
        header: Option<&ProgramHeaderInfo>,
    ) -> Option<VerifiedRecord> {
        let hdr = header?;
        let store = match &self.verified_store_path {
            Some(p) => VerifiedStore::open(p),
            None => VerifiedStore::open_default().ok()?,
        };
        store.get(program_id, &hdr.image_id).ok().flatten()
    }

    /// Resolves `program_id` to its on-chain loader header, canonical deployer entry,
    /// SPEL IDL (gracefully degrading to `Unavailable`), and local verification mark.
    pub async fn resolve(&self, program_id: AccountId) -> Result<ResolvedProgram> {
        let header = self.get_header(program_id).await?;
        let deployer_entry = self.get_deployer_entry(program_id).await?;
        let idl = match &deployer_entry {
            Some(entry) => self.fetch_idl_for_entry(entry).await,
            None => IdlStatus::Unavailable {
                reason: IdlUnavailableReason::NoEntry,
            },
        };
        let local_verification = self.lookup_local_verification(program_id, header.as_ref());
        Ok(ResolvedProgram {
            program_id,
            header,
            deployer_entry,
            idl,
            local_verification,
        })
    }

    /// Resolves a specific registry `entry` (deployer or third-party) to its header, IDL,
    /// and local verification mark without mislabeling third-party entries as deployer entries.
    pub async fn resolve_entry(&self, entry: &Entry) -> Result<ResolvedEntry> {
        let header = self.get_header(entry.program_id).await?;
        let idl = self.fetch_idl_for_entry(entry).await;
        let local_verification = self.lookup_local_verification(entry.program_id, header.as_ref());
        Ok(ResolvedEntry {
            program_id: entry.program_id,
            header,
            entry: entry.clone(),
            idl,
            local_verification,
        })
    }

    /// Enumerates all registered entries by scanning slots `0..first_empty` and reading
    /// each referenced entry PDA in batches.
    pub async fn list(&self) -> Result<Vec<Entry>> {
        let mut entry_addrs = Vec::new();
        let mut cursor = 0u64;
        'scan: loop {
            let (slots, next_cursor) = slot_batch(cursor, SCAN_BATCH_SIZE as u64);
            let results = stream::iter(
                slots
                    .iter()
                    .copied()
                    .map(|s| async move { self.get_slot(s).await }),
            )
            .buffered(SCAN_BATCH_SIZE)
            .collect::<Vec<_>>()
            .await;

            for res in results {
                match res? {
                    Some(addr) => entry_addrs.push(addr),
                    None => break 'scan,
                }
            }
            match next_cursor {
                Some(next) => cursor = next,
                None => break 'scan,
            }
        }

        let entry_results = stream::iter(
            entry_addrs
                .into_iter()
                .map(|addr| async move { self.get_entry_at(addr).await }),
        )
        .buffered(SCAN_BATCH_SIZE)
        .collect::<Vec<_>>()
        .await;

        let mut entries = Vec::with_capacity(entry_results.len());
        for res in entry_results {
            if let Some(entry) = res? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Searches all registered entries matching `query`.
    pub async fn search(&self, query: &SearchQuery) -> Result<Vec<Entry>> {
        let all = self.list().await?;
        Ok(filter_entries(&all, query))
    }

    /// Returns all third-party entries registered for `program_id`.
    pub async fn third_party_entries(&self, program_id: AccountId) -> Result<Vec<Entry>> {
        let all = self.list().await?;
        Ok(filter_third_party_entries(&all, program_id))
    }

    /// Verifies the canonical deployer entry for `program_id` against its on-chain header.
    pub async fn verify(
        &self,
        program_id: AccountId,
        opts: &VerifyOptions,
    ) -> Result<VerificationResult> {
        let entry = self
            .get_deployer_entry(program_id)
            .await?
            .ok_or(SdkError::EntryNotFound(program_id))?;
        self.verify_entry(&entry, opts).await
    }

    /// Verifies any registry `entry` (deployer or third-party) against `entry.program_id`'s
    /// on-chain header.
    pub async fn verify_entry(
        &self,
        entry: &Entry,
        opts: &VerifyOptions,
    ) -> Result<VerificationResult> {
        let mut effective = opts.clone();
        if effective.store_path.is_none() {
            effective.store_path.clone_from(&self.verified_store_path);
        }
        verify_entry(&self.rpc, &self.storage, entry, &effective).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use common::{block::TransactionReceipt, HashType};
    use lee_core::program::{ProgramHeader, PROGRAM_LOADER_ACCOUNT_ID};
    use program_loader_core::LoaderActorState as _;
    use registry_core::{
        seeds::{dep_pda, slot_pda, tp_pda},
        BuildConfig, Fields, Kind, SlotState,
    };
    use std::{collections::HashMap, sync::Mutex};
    use tempfile::tempdir;

    use crate::storage::{publish_idl, LocalDir};

    #[derive(Default)]
    struct MockRpc {
        actors: Mutex<HashMap<(AccountId, AccountId), Vec<u8>>>,
    }

    impl MockRpc {
        fn insert(&self, account: AccountId, program: AccountId, bytes: Vec<u8>) {
            self.actors
                .lock()
                .unwrap()
                .insert((account, program), bytes);
        }
    }

    #[async_trait]
    impl SequencerRpc for MockRpc {
        async fn get_actor_state(&self, actor: Actor) -> Result<Option<Vec<u8>>> {
            Ok(self
                .actors
                .lock()
                .unwrap()
                .get(&(actor.account_id, actor.program_account_id))
                .cloned())
        }

        async fn get_transaction_receipt(
            &self,
            _tx_hash: HashType,
        ) -> Result<Option<TransactionReceipt>> {
            Ok(None)
        }

        async fn check_health(&self) -> Result<()> {
            Ok(())
        }
    }

    struct FailingStorage;

    #[async_trait]
    impl StorageClient for FailingStorage {
        async fn upload(&self, _data: &[u8]) -> Result<String> {
            Err(SdkError::Storage("storage node offline".into()))
        }
        async fn download(&self, _cid: &str) -> Result<Vec<u8>> {
            Err(SdkError::Storage("connection refused".into()))
        }
    }

    fn sample_fields(idl_cid: &str, idl_sha256: [u8; 32]) -> Fields {
        Fields {
            name: "my-token".into(),
            version: "0.1.0".into(),
            author_name: "Alice".into(),
            description: "Fungible token program".into(),
            tags: vec!["defi".into(), "token".into()],
            idl_cid: idl_cid.into(),
            idl_sha256,
            code_cid: "code-cid".into(),
            source_url: "https://github.com/logos-co/example".into(),
            commit: "deadbeef".into(),
            build: BuildConfig {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "guest/Cargo.toml".into(),
                bin_name: "token".into(),
            },
            claimed_image_id: [0x11; 32],
        }
    }

    fn insert_header(rpc: &MockRpc, program_id: AccountId, image_id: [u32; 8], immutable: bool) {
        let header = ProgramHeader {
            image_id,
            program_first_segment: AccountId::new([99; 32]),
            immutable,
        };
        rpc.insert(
            program_id,
            PROGRAM_LOADER_ACCOUNT_ID,
            header.to_loader_actor_state(),
        );
    }

    fn insert_entry(rpc: &MockRpc, reg: AccountId, slot: u64, entry: Entry) {
        let entry_addr = match entry.kind {
            Kind::Deployer => dep_pda(&reg, &entry.program_id),
            Kind::ThirdParty => tp_pda(&reg, &entry.program_id, &entry.author),
        };
        rpc.insert(entry_addr, reg, RegistryState::Entry(entry).encode());
        rpc.insert(
            slot_pda(&reg, slot),
            reg,
            RegistryState::Slot(SlotState {
                entry_address: entry_addr,
            })
            .encode(),
        );
    }

    #[tokio::test]
    async fn resolve_happy_path_and_graceful_degradation_across_all_idl_failure_modes() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path().join("store")).unwrap();
        let verified_path = dir.path().join("verified.json");

        let idl_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../idl/registry.json");
        let idl_bytes = std::fs::read(&idl_path).unwrap();
        let published = publish_idl(&store, &idl_bytes).await.unwrap();

        let rpc = MockRpc::default();
        insert_header(&rpc, prog, [7; 8], false);

        let entry = Entry {
            program_id: prog,
            author: prog,
            kind: Kind::Deployer,
            fields: sample_fields(&published.cid, published.sha256),
            registered_at_ms: 1000,
            updated_at_ms: 1000,
            slot: 0,
        };
        insert_entry(&rpc, reg, 0, entry.clone());

        let client =
            RegistryClient::new(reg, rpc, store.clone()).with_verified_store(&verified_path);
        let resolved = client.resolve(prog).await.unwrap();
        assert_eq!(resolved.deployer_entry.as_ref(), Some(&entry));
        assert!(!resolved.header.as_ref().unwrap().immutable);
        assert!(resolved.idl.is_available());
        assert_eq!(resolved.idl.idl().unwrap().name, "registry");

        // 1. Storage unreachable -> FetchFailed, metadata still intact
        let rpc_offline = MockRpc::default();
        insert_header(&rpc_offline, prog, [7; 8], true);
        insert_entry(&rpc_offline, reg, 0, entry.clone());
        let offline_client = RegistryClient::new(reg, rpc_offline, FailingStorage);
        let r = offline_client.resolve(prog).await.unwrap();
        assert_eq!(r.deployer_entry.as_ref(), Some(&entry));
        assert!(matches!(
            r.idl,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::FetchFailed(_)
            }
        ));

        // 2. Missing CID -> MissingCid
        let mut no_cid = entry.clone();
        no_cid.fields.idl_cid.clear();
        assert!(matches!(
            client.fetch_idl_for_entry(&no_cid).await,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::MissingCid
            }
        ));

        // 3. Hash mismatch -> HashMismatch
        let mut wrong_hash = entry.clone();
        wrong_hash.fields.idl_sha256 = [0xaa; 32];
        assert!(matches!(
            client.fetch_idl_for_entry(&wrong_hash).await,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::HashMismatch { .. }
            }
        ));

        // 4. Invalid UTF-8 -> InvalidUtf8
        let bad_utf8 = [0xff, 0xfe, 0xfd];
        let bad_utf8_cid = store.upload(&bad_utf8).await.unwrap();
        let mut bad_utf8_entry = entry.clone();
        bad_utf8_entry.fields.idl_cid = bad_utf8_cid;
        bad_utf8_entry.fields.idl_sha256 = sha256_bytes(&bad_utf8);
        assert!(matches!(
            client.fetch_idl_for_entry(&bad_utf8_entry).await,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::InvalidUtf8(_)
            }
        ));

        // 5. Malformed JSON / wrong IDL version -> ParseFailed
        let v1_json = br#"{"version":"0.1.0","name":"old","instructions":[]}"#;
        let v1_cid = store.upload(v1_json).await.unwrap();
        let mut v1_entry = entry;
        v1_entry.fields.idl_cid = v1_cid;
        v1_entry.fields.idl_sha256 = sha256_bytes(v1_json);
        assert!(matches!(
            client.fetch_idl_for_entry(&v1_entry).await,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::ParseFailed(_)
            }
        ));
    }

    #[tokio::test]
    async fn list_search_and_third_party_entries() {
        let reg = AccountId::new([9; 32]);
        let prog1 = AccountId::new([1; 32]);
        let prog2 = AccountId::new([2; 32]);
        let tp_author = AccountId::new([3; 32]);
        let griefer = AccountId::new([4; 32]);

        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();
        let rpc = MockRpc::default();

        let e0 = Entry {
            program_id: prog1,
            author: prog1,
            kind: Kind::Deployer,
            fields: sample_fields("c0", [0; 32]),
            registered_at_ms: 100,
            updated_at_ms: 100,
            slot: 0,
        };
        let mut f1 = sample_fields("c1", [0; 32]);
        f1.name = "amm-pool".into();
        f1.author_name = "Bob".into();
        f1.tags = vec!["swap".into()];
        let e1 = Entry {
            program_id: prog2,
            author: prog2,
            kind: Kind::Deployer,
            fields: f1,
            registered_at_ms: 200,
            updated_at_ms: 200,
            slot: 1,
        };
        let mut f2 = sample_fields("c2", [0; 32]);
        f2.name = "community-token".into();
        f2.author_name = "Carol".into();
        let e2 = Entry {
            program_id: prog1,
            author: tp_author,
            kind: Kind::ThirdParty,
            fields: f2,
            registered_at_ms: 300,
            updated_at_ms: 300,
            slot: 2,
        };
        // Griefed far slot 100 (after empty slot 3) should NOT stop or pollute contiguous enumeration
        let mut f_grief = sample_fields("c100", [0; 32]);
        f_grief.name = "grief".into();
        let e_grief = Entry {
            program_id: prog2,
            author: griefer,
            kind: Kind::ThirdParty,
            fields: f_grief,
            registered_at_ms: 400,
            updated_at_ms: 400,
            slot: 100,
        };

        insert_entry(&rpc, reg, 0, e0.clone());
        insert_entry(&rpc, reg, 1, e1.clone());
        insert_entry(&rpc, reg, 2, e2.clone());
        insert_entry(&rpc, reg, 100, e_grief);

        let client = RegistryClient::new(reg, rpc, store);
        assert_eq!(client.find_next_empty_slot().await.unwrap(), 3);

        let all = client.list().await.unwrap();
        assert_eq!(all, vec![e0.clone(), e1.clone(), e2.clone()]);

        let by_name = client.search(&SearchQuery::text("amm")).await.unwrap();
        assert_eq!(by_name, vec![e1]);

        let by_author = client
            .search(&SearchQuery::default().with_author("carol"))
            .await
            .unwrap();
        assert_eq!(by_author, vec![e2.clone()]);

        let by_tag = client
            .search(&SearchQuery::default().with_tag("DEFI"))
            .await
            .unwrap();
        assert_eq!(by_tag, vec![e0, e2.clone()]);

        let tp = client.third_party_entries(prog1).await.unwrap();
        assert_eq!(tp, vec![e2]);
    }

    #[tokio::test]
    async fn resolve_entry_preserves_deployer_and_third_party_kinds() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let tp_author = AccountId::new([2; 32]);
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();
        let rpc = MockRpc::default();
        insert_header(&rpc, prog, [7; 8], true);

        let dep = Entry {
            program_id: prog,
            author: prog,
            kind: Kind::Deployer,
            fields: sample_fields("", [0; 32]),
            registered_at_ms: 100,
            updated_at_ms: 100,
            slot: 0,
        };
        let tp = Entry {
            program_id: prog,
            author: tp_author,
            kind: Kind::ThirdParty,
            fields: sample_fields("", [0; 32]),
            registered_at_ms: 200,
            updated_at_ms: 200,
            slot: 1,
        };
        let client = RegistryClient::new(reg, rpc, store);

        let res_dep = client.resolve_entry(&dep).await.unwrap();
        assert_eq!(res_dep.entry, dep);
        assert_eq!(res_dep.entry.kind, Kind::Deployer);
        assert!(res_dep.header.is_some());

        let res_tp = client.resolve_entry(&tp).await.unwrap();
        assert_eq!(res_tp.entry, tp);
        assert_eq!(res_tp.entry.kind, Kind::ThirdParty);
        assert!(res_tp.header.is_some());
    }

    #[tokio::test]
    async fn resolve_handles_no_entry_missing_header_and_local_verification() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path().join("store")).unwrap();
        let verified_path = dir.path().join("verified.json");
        let rpc = MockRpc::default();

        // Missing header and no entry
        let client =
            RegistryClient::new(reg, rpc, store.clone()).with_verified_store(&verified_path);
        let r_empty = client.resolve(prog).await.unwrap();
        assert!(r_empty.header.is_none());
        assert!(r_empty.deployer_entry.is_none());
        assert!(r_empty.local_verification.is_none());
        assert!(matches!(
            r_empty.idl,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::NoEntry
            }
        ));

        // Present header with matching local verification record
        let rpc2 = MockRpc::default();
        insert_header(&rpc2, prog, [7; 8], true);
        let hdr = read_program_header(&rpc2, prog).await.unwrap().unwrap();
        let vstore = VerifiedStore::open(&verified_path);
        let rec = VerifiedRecord {
            program_id: prog.to_string(),
            image_id: hdr.image_id_hex.clone(),
            immutable: true,
            verified_at_ms: 42,
            source_origin: crate::verify::SourceOrigin::StorageCid { cid: "c".into() },
            commit: "abc".into(),
            build: crate::verify::BuildConfigSnapshot {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "guest/Cargo.toml".into(),
                bin_name: "prog".into(),
            },
            entry_author: prog.to_string(),
            entry_kind: "deployer".into(),
        };
        vstore.record(rec.clone()).unwrap();

        let client2 = RegistryClient::new(reg, rpc2, store).with_verified_store(&verified_path);
        let r_verified = client2.resolve(prog).await.unwrap();
        assert_eq!(r_verified.local_verification, Some(rec));
    }

    #[tokio::test]
    async fn list_spans_multiple_batches_and_slot_scan_handles_u64_max() {
        let reg = AccountId::new([9; 32]);
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();
        let rpc = MockRpc::default();

        let mut expected = Vec::new();
        for i in 0u64..20 {
            let mut id_bytes = [0u8; 32];
            id_bytes[0] = (i + 1) as u8;
            let prog = AccountId::new(id_bytes);
            let e = Entry {
                program_id: prog,
                author: prog,
                kind: Kind::Deployer,
                fields: sample_fields("c", [0; 32]),
                registered_at_ms: 100 + i,
                updated_at_ms: 100 + i,
                slot: i,
            };
            insert_entry(&rpc, reg, i, e.clone());
            expected.push(e);
        }

        let client = RegistryClient::new(reg, rpc, store.clone());
        assert_eq!(client.find_next_empty_slot().await.unwrap(), 20);
        assert_eq!(client.list().await.unwrap(), expected);

        // u64::MAX empty -> returns Ok(u64::MAX) without looping
        assert_eq!(
            client.find_next_empty_slot_from(u64::MAX).await.unwrap(),
            u64::MAX
        );

        // u64::MAX occupied -> returns Err(Validation) instead of spinning forever
        let rpc_full = MockRpc::default();
        let prog_max = AccountId::new([42; 32]);
        let e_max = Entry {
            program_id: prog_max,
            author: prog_max,
            kind: Kind::Deployer,
            fields: sample_fields("c", [0; 32]),
            registered_at_ms: 1,
            updated_at_ms: 1,
            slot: u64::MAX,
        };
        insert_entry(&rpc_full, reg, u64::MAX, e_max);
        let client_full = RegistryClient::new(reg, rpc_full, store);
        assert!(matches!(
            client_full.find_next_empty_slot_from(u64::MAX).await,
            Err(SdkError::Validation(_))
        ));
    }

    #[tokio::test]
    async fn wrong_variant_state_returns_decode_error() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();
        let rpc = MockRpc::default();

        let entry = Entry {
            program_id: prog,
            author: prog,
            kind: Kind::Deployer,
            fields: sample_fields("c", [0; 32]),
            registered_at_ms: 1,
            updated_at_ms: 1,
            slot: 0,
        };
        // Store Slot at entry PDA and Entry at slot PDA
        rpc.insert(
            dep_pda(&reg, &prog),
            reg,
            RegistryState::Slot(SlotState {
                entry_address: prog,
            })
            .encode(),
        );
        rpc.insert(slot_pda(&reg, 0), reg, RegistryState::Entry(entry).encode());

        let client = RegistryClient::new(reg, rpc, store);
        assert!(matches!(
            client.get_deployer_entry(prog).await,
            Err(SdkError::Decode(_))
        ));
        assert!(matches!(client.get_slot(0).await, Err(SdkError::Decode(_))));
    }

    #[tokio::test]
    async fn oversized_idl_degrades_gracefully_to_fetch_failed() {
        struct BoundedRejectStorage;

        #[async_trait]
        impl StorageClient for BoundedRejectStorage {
            async fn upload(&self, _data: &[u8]) -> Result<String> {
                Err(SdkError::Storage("unsupported".into()))
            }
            async fn download(&self, _cid: &str) -> Result<Vec<u8>> {
                panic!("fetch_idl_for_entry must call download_bounded");
            }
            async fn download_bounded(&self, _cid: &str, max_bytes: usize) -> Result<Vec<u8>> {
                assert_eq!(max_bytes, crate::storage::MAX_IDL_BYTES);
                Err(SdkError::Storage("response exceeded max size".into()))
            }
        }

        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let rpc = MockRpc::default();
        insert_header(&rpc, prog, [7; 8], true);
        let entry = Entry {
            program_id: prog,
            author: prog,
            kind: Kind::Deployer,
            fields: sample_fields("huge-cid", [0; 32]),
            registered_at_ms: 1,
            updated_at_ms: 1,
            slot: 0,
        };
        insert_entry(&rpc, reg, 0, entry.clone());

        let client = RegistryClient::new(reg, rpc, BoundedRejectStorage);
        let resolved = client.resolve(prog).await.unwrap();
        assert_eq!(resolved.deployer_entry, Some(entry));
        assert!(matches!(
            resolved.idl,
            IdlStatus::Unavailable {
                reason: IdlUnavailableReason::FetchFailed(msg)
            } if msg.contains("max size")
        ));
    }
}
