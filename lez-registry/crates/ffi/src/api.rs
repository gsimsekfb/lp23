//! Pure-Rust JSON API implementing PDA derivation, account/header/clock decoding, IDL validation, entry search, and transaction planning for `registry_ffi`.

use std::{fmt, str::FromStr};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use clock_core::{clock_actor, ClockAccountData};
use lee_core::{
    account::AccountId,
    program::{ProgramHeader, ProgramId, PROGRAM_LOADER_ACCOUNT_ID},
};
use program_loader_core::LoaderActorState as _;
use registry_core::{
    limits::{
        MAX_AUTHOR_NAME, MAX_BUILD_FIELD, MAX_CID, MAX_COMMIT, MAX_DESCRIPTION, MAX_NAME, MAX_TAG,
        MAX_TAGS, MAX_VERSION, TS_WINDOW_MS,
    },
    seeds::{dep_pda, slot_pda, tp_pda},
    BuildConfig, Entry, Fields, Hash32, Kind, Message, RegistryState,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use spel_framework_core::idl::SpelIdl;

pub type ApiResult = Result<Value, ApiError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError(&'static str);

impl ApiError {
    #[must_use]
    pub const fn new(code: &'static str) -> Self {
        Self(code)
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.0
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ApiError {}

// ---------------------------------------------------------------------------
// Account / hash formatting helpers
// ---------------------------------------------------------------------------

fn account_id_hex(id: &AccountId) -> String {
    hex::encode(id.as_ref())
}

fn is_all_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| *b == 0)
}

fn parse_account_id(raw: &str, allow_zero: bool) -> Result<AccountId, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ApiError("invalid_account_id"));
    }

    let hex_candidate = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex_candidate.len() == 64 && hex_candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes = hex::decode(hex_candidate).map_err(|_| ApiError("invalid_account_id"))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| ApiError("invalid_account_id"))?;
        if !allow_zero && is_all_zero(&arr) {
            return Err(ApiError("invalid_account_id"));
        }
        return Ok(AccountId::new(arr));
    }

    let id = AccountId::from_str(trimmed).map_err(|_| ApiError("invalid_account_id"))?;
    if !allow_zero && is_all_zero(id.as_ref()) {
        return Err(ApiError("invalid_account_id"));
    }
    Ok(id)
}

fn parse_hash32_hex_opt(raw: &str) -> Result<Hash32, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok([0u8; 32]);
    }
    let hex_str = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex_str.len() != 64 {
        return Err(ApiError("invalid_hash"));
    }
    let bytes = hex::decode(hex_str).map_err(|_| ApiError("invalid_hash"))?;
    bytes.try_into().map_err(|_| ApiError("invalid_hash"))
}

fn program_id_to_hash32(id: &ProgramId) -> Hash32 {
    let mut out = [0u8; 32];
    for (i, word) in id.iter().enumerate() {
        let start = i * 4;
        out[start..start + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn sha256_bytes(data: &[u8]) -> Hash32 {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

fn kind_str(kind: Kind) -> &'static str {
    match kind {
        Kind::Deployer => "deployer",
        Kind::ThirdParty => "third_party",
    }
}

fn entry_pda_for(registry_id: &AccountId, program_id: &AccountId, signer: &AccountId) -> AccountId {
    if signer == program_id {
        dep_pda(registry_id, program_id)
    } else {
        tp_pda(registry_id, program_id, signer)
    }
}

fn entry_to_json(entry: &Entry) -> Value {
    json!({
        "programId": entry.program_id.to_string(),
        "programIdHex": account_id_hex(&entry.program_id),
        "author": entry.author.to_string(),
        "authorHex": account_id_hex(&entry.author),
        "kind": kind_str(entry.kind),
        "name": entry.fields.name,
        "version": entry.fields.version,
        "authorName": entry.fields.author_name,
        "description": entry.fields.description,
        "tags": entry.fields.tags,
        "idlCid": entry.fields.idl_cid,
        "idlSha256": hex::encode(entry.fields.idl_sha256),
        "codeCid": entry.fields.code_cid,
        "sourceUrl": entry.fields.source_url,
        "commit": entry.fields.commit,
        "build": {
            "dockerTag": entry.fields.build.docker_tag,
            "manifestPath": entry.fields.build.manifest_path,
            "binName": entry.fields.build.bin_name,
        },
        "claimedImageId": hex::encode(entry.fields.claimed_image_id),
        "registeredAtMs": entry.registered_at_ms,
        "updatedAtMs": entry.updated_at_ms,
        "slot": entry.slot,
    })
}

// ---------------------------------------------------------------------------
// Account read input shape (matches `registry_account_read.cpp`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct ActorStateEntry {
    pub program: String,
    pub data: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AccountData {
    #[allow(dead_code)]
    pub nonce: String,
    pub actor_states: Vec<ActorStateEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AccountRead {
    #[allow(dead_code)]
    pub id: String,
    pub status: String,
    pub account: Option<AccountData>,
}

fn extract_actor_state(
    read: &AccountRead,
    program_id: &AccountId,
) -> Result<Option<Vec<u8>>, ApiError> {
    if read.status == "not_found" {
        return Ok(None);
    }
    if read.status != "ok" {
        return Err(ApiError("account_read_failed"));
    }
    let account = read
        .account
        .as_ref()
        .ok_or(ApiError("invalid_account_data"))?;
    let wanted_hex = account_id_hex(program_id);
    for entry in &account.actor_states {
        let prog_hex = entry.program.trim().to_ascii_lowercase();
        if prog_hex == wanted_hex {
            let data = entry.data.trim();
            if data.is_empty() {
                return Ok(None);
            }
            let bytes = hex::decode(data).map_err(|_| ApiError("invalid_account_data"))?;
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

fn decode_registry_state(bytes: &[u8]) -> Result<RegistryState, ApiError> {
    borsh::from_slice::<RegistryState>(bytes).map_err(|_| ApiError("invalid_registry_state"))
}

// ---------------------------------------------------------------------------
// Request DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmptyRequest {}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeriveAddressesRequest {
    pub registry_id: String,
    pub program_id: Option<String>,
    pub author: Option<String>,
    pub slot: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeRegistryAccountRequest {
    pub registry_id: String,
    pub account: AccountRead,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeHeaderRequest {
    pub account: AccountRead,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeClockRequest {
    pub account: Option<AccountRead>,
    pub now_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParseIdlRequest {
    pub raw_json: Option<String>,
    pub base64_chunks: Option<Vec<String>>,
    pub expected_sha256_hex: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchEntriesRequest {
    pub entries: Vec<Value>,
    pub text: Option<String>,
    pub author: Option<String>,
    pub tag: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildConfigInput {
    #[serde(default)]
    pub docker_tag: String,
    #[serde(default)]
    pub manifest_path: String,
    #[serde(default)]
    pub bin_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldsInput {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub idl_cid: String,
    #[serde(default)]
    pub idl_sha256: String,
    #[serde(default)]
    pub code_cid: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub docker_tag: Option<String>,
    #[serde(default)]
    pub manifest_path: Option<String>,
    #[serde(default)]
    pub bin_name: Option<String>,
    #[serde(default)]
    pub build: Option<BuildConfigInput>,
    #[serde(default)]
    pub claimed_image_id: String,
}

impl FieldsInput {
    fn into_fields(self) -> Result<Fields, ApiError> {
        let nested = self.build.unwrap_or_default();
        let fields = Fields {
            name: self.name,
            version: self.version,
            author_name: self.author_name,
            description: self.description,
            tags: self.tags,
            idl_cid: self.idl_cid,
            idl_sha256: parse_hash32_hex_opt(&self.idl_sha256)?,
            code_cid: self.code_cid,
            source_url: self.source_url,
            commit: self.commit,
            build: BuildConfig {
                docker_tag: self.docker_tag.unwrap_or(nested.docker_tag),
                manifest_path: self.manifest_path.unwrap_or(nested.manifest_path),
                bin_name: self.bin_name.unwrap_or(nested.bin_name),
            },
            claimed_image_id: parse_hash32_hex_opt(&self.claimed_image_id)?,
        };
        fields.validate().map_err(|_| ApiError("invalid_fields"))?;
        Ok(fields)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRegisterRequest {
    pub registry_id: String,
    pub program_id: String,
    pub signer: String,
    pub slot: u64,
    pub ts: u64,
    pub authorize_signer: Option<bool>,
    pub fields: FieldsInput,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanUpdateRequest {
    pub registry_id: String,
    pub program_id: String,
    pub signer: String,
    pub ts: u64,
    pub fields: FieldsInput,
}

// ---------------------------------------------------------------------------
// API operations
// ---------------------------------------------------------------------------

pub fn constants(_req: EmptyRequest) -> ApiResult {
    let clock = clock_actor();
    Ok(json!({
        "programLoaderIdHex": account_id_hex(&PROGRAM_LOADER_ACCOUNT_ID),
        "clockAccountIdHex": account_id_hex(&clock.account_id),
        "clockProgramIdHex": account_id_hex(&clock.program_account_id),
        "tsWindowMs": TS_WINDOW_MS,
        "limits": {
            "maxName": MAX_NAME,
            "maxVersion": MAX_VERSION,
            "maxAuthorName": MAX_AUTHOR_NAME,
            "maxDescription": MAX_DESCRIPTION,
            "maxTags": MAX_TAGS,
            "maxTag": MAX_TAG,
            "maxCid": MAX_CID,
            "maxSourceUrl": registry_core::limits::MAX_SOURCE_URL,
            "maxCommit": MAX_COMMIT,
            "maxBuildField": MAX_BUILD_FIELD,
        }
    }))
}

pub fn derive_addresses(req: DeriveAddressesRequest) -> ApiResult {
    let registry_id = parse_account_id(&req.registry_id, false)?;
    let mut out = json!({
        "registryId": registry_id.to_string(),
        "registryIdHex": account_id_hex(&registry_id),
    });

    if let Some(raw_prog) = req.program_id.as_deref().filter(|s| !s.trim().is_empty()) {
        let program_id = parse_account_id(raw_prog, false)?;
        let dep = dep_pda(&registry_id, &program_id);
        out["programId"] = json!(program_id.to_string());
        out["programIdHex"] = json!(account_id_hex(&program_id));
        out["deployerEntry"] = json!(dep.to_string());
        out["deployerEntryHex"] = json!(account_id_hex(&dep));

        if let Some(raw_author) = req.author.as_deref().filter(|s| !s.trim().is_empty()) {
            let author = parse_account_id(raw_author, false)?;
            let tp = tp_pda(&registry_id, &program_id, &author);
            out["author"] = json!(author.to_string());
            out["authorHex"] = json!(account_id_hex(&author));
            out["thirdPartyEntry"] = json!(tp.to_string());
            out["thirdPartyEntryHex"] = json!(account_id_hex(&tp));
        }
    }

    if let Some(slot) = req.slot {
        let slot_addr = slot_pda(&registry_id, slot);
        out["slot"] = json!(slot);
        out["slotAddress"] = json!(slot_addr.to_string());
        out["slotAddressHex"] = json!(account_id_hex(&slot_addr));
    }

    Ok(out)
}

pub fn decode_entry(req: DecodeRegistryAccountRequest) -> ApiResult {
    let registry_id = parse_account_id(&req.registry_id, false)?;
    let Some(bytes) = extract_actor_state(&req.account, &registry_id)? else {
        return Ok(json!({ "state": "empty" }));
    };
    match decode_registry_state(&bytes)? {
        RegistryState::Entry(entry) => Ok(json!({
            "state": "entry",
            "entry": entry_to_json(&entry),
        })),
        RegistryState::Slot(slot) => Ok(json!({
            "state": "slot",
            "slot": {
                "entryAddress": slot.entry_address.to_string(),
                "entryAddressHex": account_id_hex(&slot.entry_address),
            },
        })),
    }
}

pub fn decode_slot(req: DecodeRegistryAccountRequest) -> ApiResult {
    let registry_id = parse_account_id(&req.registry_id, false)?;
    let Some(bytes) = extract_actor_state(&req.account, &registry_id)? else {
        return Ok(json!({ "state": "empty" }));
    };
    match decode_registry_state(&bytes)? {
        RegistryState::Slot(slot) => Ok(json!({
            "state": "slot",
            "entryAddress": slot.entry_address.to_string(),
            "entryAddressHex": account_id_hex(&slot.entry_address),
        })),
        RegistryState::Entry(_) => Err(ApiError("invalid_slot_state")),
    }
}

pub fn decode_header(req: DecodeHeaderRequest) -> ApiResult {
    let Some(bytes) = extract_actor_state(&req.account, &PROGRAM_LOADER_ACCOUNT_ID)? else {
        return Ok(json!({ "deployed": false }));
    };
    let header =
        ProgramHeader::from_loader_actor_state(&bytes).ok_or(ApiError("invalid_header_data"))?;
    let image_id = program_id_to_hash32(&header.image_id);
    Ok(json!({
        "deployed": true,
        "header": {
            "imageIdHex": hex::encode(image_id),
            "firstSegment": header.program_first_segment.to_string(),
            "firstSegmentHex": account_id_hex(&header.program_first_segment),
            "immutable": header.immutable,
        }
    }))
}

/// Computes the exact same recommended transaction timestamp as `lez-registry-sdk`.
fn recommended_timestamp_ms(clock_ts: u64, now_ms: u64) -> u64 {
    if clock_ts > 0 && now_ms.saturating_sub(clock_ts) < TS_WINDOW_MS / 2 {
        clock_ts
    } else {
        now_ms.saturating_sub(30_000).max(clock_ts)
    }
}

pub fn decode_clock(req: DecodeClockRequest) -> ApiResult {
    let clock = clock_actor();
    let clock_data = match req.account.as_ref() {
        Some(acc) => match extract_actor_state(acc, &clock.program_account_id)? {
            Some(bytes) => {
                let data = borsh::from_slice::<ClockAccountData>(&bytes)
                    .map_err(|_| ApiError("invalid_clock_data"))?;
                Some(data)
            }
            None => None,
        },
        None => None,
    };
    let clock_ts = clock_data.as_ref().map_or(0, |c| c.timestamp);
    let recommended = recommended_timestamp_ms(clock_ts, req.now_ms);
    let mut out = json!({
        "recommendedTimestampMs": recommended,
    });
    if let Some(data) = clock_data {
        out["clockBlockId"] = json!(data.block_id);
        out["clockTimestampMs"] = json!(data.timestamp);
    }
    Ok(out)
}

fn idl_unavailable(kind: &str, detail: impl Into<String>, sha256_hex: Option<String>) -> Value {
    let mut out = json!({
        "available": false,
        "reason": {
            "kind": kind,
            "detail": detail.into(),
        }
    });
    if let Some(h) = sha256_hex {
        out["sha256Hex"] = json!(h);
    }
    out
}

/// Maximum allowed IDL payload size in bytes (4 MiB, matching `lez-registry-sdk`).
pub(crate) const MAX_IDL_BYTES: usize = 4 * 1024 * 1024;

pub fn parse_idl(req: ParseIdlRequest) -> ApiResult {
    let bytes = if let Some(chunks) = req.base64_chunks {
        const MAX_B64_CHUNK_LEN: usize = (MAX_IDL_BYTES / 3 + 2) * 4;
        let mut combined = Vec::new();
        for chunk in chunks {
            let trimmed = chunk.trim();
            if trimmed.len() > MAX_B64_CHUNK_LEN {
                return Ok(idl_unavailable(
                    "fetch_failed",
                    format!("IDL exceeds max size ({MAX_IDL_BYTES} bytes)"),
                    None,
                ));
            }
            let decoded = match BASE64.decode(trimmed) {
                Ok(b) => b,
                Err(e) => {
                    return Ok(idl_unavailable(
                        "decode_failed",
                        format!("invalid base64 chunk: {e}"),
                        None,
                    ));
                }
            };
            if combined.len().saturating_add(decoded.len()) > MAX_IDL_BYTES {
                return Ok(idl_unavailable(
                    "fetch_failed",
                    format!("IDL exceeds max size ({MAX_IDL_BYTES} bytes)"),
                    None,
                ));
            }
            combined.extend_from_slice(&decoded);
        }
        combined
    } else if let Some(raw) = req.raw_json {
        if raw.len() > MAX_IDL_BYTES {
            return Ok(idl_unavailable(
                "fetch_failed",
                format!("IDL exceeds max size ({MAX_IDL_BYTES} bytes)"),
                None,
            ));
        }
        raw.into_bytes()
    } else {
        return Ok(idl_unavailable(
            "missing_cid",
            "no IDL payload provided",
            None,
        ));
    };

    let actual_sha = sha256_bytes(&bytes);
    let actual_hex = hex::encode(actual_sha);

    if let Some(expected_raw) = req.expected_sha256_hex.as_deref() {
        let trimmed = expected_raw.trim();
        if !trimmed.is_empty() {
            let expected = parse_hash32_hex_opt(trimmed)?;
            if !is_all_zero(&expected) && actual_sha != expected {
                return Ok(idl_unavailable(
                    "hash_mismatch",
                    format!(
                        "IDL sha256 mismatch (expected {}, got {actual_hex})",
                        hex::encode(expected)
                    ),
                    Some(actual_hex),
                ));
            }
        }
    }

    let raw_json = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            return Ok(idl_unavailable(
                "invalid_utf8",
                format!("IDL is not valid UTF-8: {e}"),
                Some(actual_hex),
            ));
        }
    };

    match SpelIdl::from_json(&raw_json) {
        Ok(idl) => {
            let idl_value = serde_json::to_value(&idl).map_err(|_| ApiError("backend_error"))?;
            Ok(json!({
                "available": true,
                "sha256Hex": actual_hex,
                "rawJson": raw_json,
                "idl": idl_value,
            }))
        }
        Err(e) => Ok(idl_unavailable(
            "parse_failed",
            format!("IDL failed to parse: {e}"),
            Some(actual_hex),
        )),
    }
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

fn json_str_field<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn search_entries(req: SearchEntriesRequest) -> ApiResult {
    let text_q = req
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let author_q = req
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let tag_q = req
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let filtered: Vec<Value> = req
        .entries
        .into_iter()
        .filter(|entry| {
            let tags_contain = |needle: &str| {
                entry
                    .get("tags")
                    .and_then(Value::as_array)
                    .is_some_and(|tags| {
                        tags.iter()
                            .filter_map(Value::as_str)
                            .any(|t| contains_ci(t, needle))
                    })
            };
            let tags_exact = |needle: &str| {
                entry
                    .get("tags")
                    .and_then(Value::as_array)
                    .is_some_and(|tags| {
                        tags.iter()
                            .filter_map(Value::as_str)
                            .any(|t| t.to_lowercase() == needle)
                    })
            };

            if let Some(ref q) = text_q {
                let matches_text = contains_ci(json_str_field(entry, "name"), q)
                    || contains_ci(json_str_field(entry, "description"), q)
                    || contains_ci(json_str_field(entry, "authorName"), q)
                    || contains_ci(json_str_field(entry, "author"), q)
                    || contains_ci(json_str_field(entry, "authorHex"), q)
                    || contains_ci(json_str_field(entry, "programId"), q)
                    || contains_ci(json_str_field(entry, "programIdHex"), q)
                    || tags_contain(q);
                if !matches_text {
                    return false;
                }
            }
            if let Some(ref q) = author_q {
                let matches_author = contains_ci(json_str_field(entry, "authorName"), q)
                    || contains_ci(json_str_field(entry, "author"), q)
                    || contains_ci(json_str_field(entry, "authorHex"), q);
                if !matches_author {
                    return false;
                }
            }
            if let Some(ref q) = tag_q {
                if !tags_exact(q) {
                    return false;
                }
            }
            true
        })
        .collect();

    Ok(json!({ "entries": filtered }))
}

pub fn plan_register(req: PlanRegisterRequest) -> ApiResult {
    let registry_id = parse_account_id(&req.registry_id, false)?;
    let program_id = parse_account_id(&req.program_id, false)?;
    let signer = parse_account_id(&req.signer, false)?;
    let authorize_signer = req.authorize_signer.unwrap_or(true);
    let fields = req.fields.into_fields()?;

    let entry_addr = entry_pda_for(&registry_id, &program_id, &signer);
    let slot_addr = slot_pda(&registry_id, req.slot);
    let kind = if signer == program_id {
        Kind::Deployer
    } else {
        Kind::ThirdParty
    };

    let msg = Message::register(program_id, req.slot, req.ts, fields);
    let message = borsh::to_vec(&msg).map_err(|_| ApiError("backend_error"))?;
    let reg_hex = account_id_hex(&registry_id);

    Ok(json!({
        "programId": reg_hex,
        "accountIds": [
            account_id_hex(&signer),
            account_id_hex(&entry_addr),
            account_id_hex(&slot_addr),
        ],
        "actorPrograms": [reg_hex, reg_hex, reg_hex],
        "signingRequirements": [authorize_signer, false, false],
        "rootMention": 0,
        "message": message,
        "entryAddress": entry_addr.to_string(),
        "entryAddressHex": account_id_hex(&entry_addr),
        "slotAddress": slot_addr.to_string(),
        "slotAddressHex": account_id_hex(&slot_addr),
        "slot": req.slot,
        "kind": kind_str(kind),
        "ts": req.ts,
    }))
}

pub fn plan_update(req: PlanUpdateRequest) -> ApiResult {
    let registry_id = parse_account_id(&req.registry_id, false)?;
    let program_id = parse_account_id(&req.program_id, false)?;
    let signer = parse_account_id(&req.signer, false)?;
    let fields = req.fields.into_fields()?;

    let entry_addr = entry_pda_for(&registry_id, &program_id, &signer);
    let kind = if signer == program_id {
        Kind::Deployer
    } else {
        Kind::ThirdParty
    };

    let msg = Message::update(program_id, req.ts, fields);
    let message = borsh::to_vec(&msg).map_err(|_| ApiError("backend_error"))?;
    let reg_hex = account_id_hex(&registry_id);

    Ok(json!({
        "programId": reg_hex,
        "accountIds": [
            account_id_hex(&signer),
            account_id_hex(&entry_addr),
        ],
        "actorPrograms": [reg_hex, reg_hex],
        "signingRequirements": [true, false],
        "rootMention": 0,
        "message": message,
        "entryAddress": entry_addr.to_string(),
        "entryAddressHex": account_id_hex(&entry_addr),
        "kind": kind_str(kind),
        "ts": req.ts,
    }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use borsh::BorshDeserialize;
    use registry_core::SlotState;

    fn sample_fields_json() -> Value {
        json!({
            "name": "lez-registry",
            "version": "0.1.0",
            "authorName": "Alice",
            "description": "Program registry",
            "tags": ["infra", "registry"],
            "idlCid": "cid-idl",
            "idlSha256": hex::encode([0x11u8; 32]),
            "codeCid": "cid-code",
            "sourceUrl": "https://example.com/repo",
            "commit": "abcdef",
            "dockerTag": "r0.1.91.1",
            "manifestPath": "programs/registry/guest/Cargo.toml",
            "binName": "registry",
            "claimedImageId": hex::encode([0x22u8; 32]),
        })
    }

    fn make_account_read(id: &AccountId, program: &AccountId, state: &[u8]) -> AccountRead {
        AccountRead {
            id: account_id_hex(id),
            status: "ok".into(),
            account: Some(AccountData {
                nonce: "1".into(),
                actor_states: vec![ActorStateEntry {
                    program: account_id_hex(program),
                    data: hex::encode(state),
                }],
            }),
        }
    }

    #[test]
    fn constants_match_core() {
        let val = constants(EmptyRequest {}).unwrap();
        assert_eq!(
            val["programLoaderIdHex"].as_str().unwrap(),
            account_id_hex(&PROGRAM_LOADER_ACCOUNT_ID)
        );
        assert_eq!(
            val["clockAccountIdHex"].as_str().unwrap(),
            account_id_hex(&clock_actor().account_id)
        );
        assert_eq!(val["tsWindowMs"].as_u64().unwrap(), TS_WINDOW_MS);
        assert_eq!(val["limits"]["maxName"].as_u64().unwrap(), MAX_NAME as u64);
    }

    #[test]
    fn derive_addresses_accepts_hex_and_base58_and_matches_seeds() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let author = AccountId::new([2; 32]);

        let out = derive_addresses(DeriveAddressesRequest {
            registry_id: format!("0x{}", account_id_hex(&reg).to_uppercase()),
            program_id: Some(prog.to_string()),
            author: Some(account_id_hex(&author)),
            slot: Some(7),
        })
        .unwrap();

        assert_eq!(
            out["deployerEntryHex"],
            account_id_hex(&dep_pda(&reg, &prog))
        );
        assert_eq!(
            out["thirdPartyEntryHex"],
            account_id_hex(&tp_pda(&reg, &prog, &author))
        );
        assert_eq!(out["slotAddressHex"], account_id_hex(&slot_pda(&reg, 7)));

        assert!(derive_addresses(DeriveAddressesRequest {
            registry_id: "00".repeat(32),
            program_id: None,
            author: None,
            slot: None,
        })
        .is_err());
    }

    #[test]
    fn decode_entry_and_slot_roundtrip() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let entry = Entry {
            program_id: prog,
            author: prog,
            kind: Kind::Deployer,
            fields: Fields {
                name: "demo".into(),
                version: "0.2.0".into(),
                author_name: "Bob".into(),
                description: "desc".into(),
                tags: vec!["tag1".into()],
                idl_cid: "cid1".into(),
                idl_sha256: [0xaa; 32],
                code_cid: "cid2".into(),
                source_url: String::new(),
                commit: "abc".into(),
                build: BuildConfig {
                    docker_tag: "r0.1.91.1".into(),
                    manifest_path: "m/Cargo.toml".into(),
                    bin_name: "demo".into(),
                },
                claimed_image_id: [0xbb; 32],
            },
            registered_at_ms: 1000,
            updated_at_ms: 2000,
            slot: 3,
        };
        let entry_addr = dep_pda(&reg, &prog);
        let decoded = decode_entry(DecodeRegistryAccountRequest {
            registry_id: reg.to_string(),
            account: make_account_read(&entry_addr, &reg, &RegistryState::Entry(entry).encode()),
        })
        .unwrap();
        assert_eq!(decoded["state"], "entry");
        assert_eq!(decoded["entry"]["kind"], "deployer");
        assert_eq!(decoded["entry"]["name"], "demo");
        assert_eq!(decoded["entry"]["slot"], 3);

        let slot_addr = slot_pda(&reg, 3);
        let decoded_slot = decode_slot(DecodeRegistryAccountRequest {
            registry_id: account_id_hex(&reg),
            account: make_account_read(
                &slot_addr,
                &reg,
                &RegistryState::Slot(SlotState {
                    entry_address: entry_addr,
                })
                .encode(),
            ),
        })
        .unwrap();
        assert_eq!(decoded_slot["state"], "slot");
        assert_eq!(decoded_slot["entryAddressHex"], account_id_hex(&entry_addr));

        // Empty account
        let empty = decode_entry(DecodeRegistryAccountRequest {
            registry_id: reg.to_string(),
            account: AccountRead {
                id: account_id_hex(&entry_addr),
                status: "not_found".into(),
                account: None,
            },
        })
        .unwrap();
        assert_eq!(empty["state"], "empty");
    }

    #[test]
    fn decode_header_and_clock() {
        let prog = AccountId::new([1; 32]);
        let image_id: ProgramId = [
            u32::from_le_bytes([0xf9, 0x1b, 0x7e, 0x10]),
            u32::from_le_bytes([0xd1, 0xf2, 0x67, 0x67]),
            u32::from_le_bytes([0xdc, 0x17, 0x1f, 0xcf]),
            u32::from_le_bytes([0x04, 0xa2, 0x42, 0x9e]),
            u32::from_le_bytes([0xef, 0x8c, 0x41, 0xbc]),
            u32::from_le_bytes([0x6d, 0x92, 0x1b, 0xc6]),
            u32::from_le_bytes([0x73, 0xae, 0xe9, 0x06]),
            u32::from_le_bytes([0xa3, 0x57, 0x98, 0xec]),
        ];
        let header = ProgramHeader {
            image_id,
            program_first_segment: AccountId::new([42; 32]),
            immutable: true,
        };
        let out = decode_header(DecodeHeaderRequest {
            account: make_account_read(
                &prog,
                &PROGRAM_LOADER_ACCOUNT_ID,
                &header.to_loader_actor_state(),
            ),
        })
        .unwrap();
        assert_eq!(out["deployed"], true);
        assert_eq!(out["header"]["immutable"], true);
        assert_eq!(
            out["header"]["imageIdHex"],
            "f91b7e10d1f26767dc171fcf04a2429eef8c41bc6d921bc673aee906a35798ec"
        );

        let clock = clock_actor();
        let now = 1_700_000_000_000u64;
        let fresh_bytes = borsh::to_vec(&ClockAccountData {
            block_id: 12,
            timestamp: now - 10_000,
        })
        .unwrap();
        let clk_out = decode_clock(DecodeClockRequest {
            account: Some(make_account_read(
                &clock.account_id,
                &clock.program_account_id,
                &fresh_bytes,
            )),
            now_ms: now,
        })
        .unwrap();
        assert_eq!(clk_out["clockBlockId"], 12);
        assert_eq!(clk_out["recommendedTimestampMs"], now - 10_000);

        let missing_clk = decode_clock(DecodeClockRequest {
            account: None,
            now_ms: now,
        })
        .unwrap();
        assert_eq!(missing_clk["recommendedTimestampMs"], now - 30_000);
    }

    #[test]
    fn parse_idl_happy_and_failure_modes() {
        let idl_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../idl/registry.json");
        let idl_bytes = std::fs::read(&idl_path).unwrap();
        let expected = hex::encode(sha256_bytes(&idl_bytes));
        let mid = idl_bytes.len() / 2;
        let chunks = vec![
            BASE64.encode(&idl_bytes[..mid]),
            BASE64.encode(&idl_bytes[mid..]),
        ];

        let ok = parse_idl(ParseIdlRequest {
            raw_json: None,
            base64_chunks: Some(chunks),
            expected_sha256_hex: Some(expected),
        })
        .unwrap();
        assert_eq!(ok["available"], true);
        assert_eq!(ok["idl"]["name"], "registry");

        let mismatch = parse_idl(ParseIdlRequest {
            raw_json: Some(String::from_utf8(idl_bytes).unwrap()),
            base64_chunks: None,
            expected_sha256_hex: Some("aa".repeat(32)),
        })
        .unwrap();
        assert_eq!(mismatch["available"], false);
        assert_eq!(mismatch["reason"]["kind"], "hash_mismatch");

        let bad_utf8 = parse_idl(ParseIdlRequest {
            raw_json: None,
            base64_chunks: Some(vec![BASE64.encode([0xff, 0xfe])]),
            expected_sha256_hex: None,
        })
        .unwrap();
        assert_eq!(bad_utf8["available"], false);
        assert_eq!(bad_utf8["reason"]["kind"], "invalid_utf8");

        let bad_json = parse_idl(ParseIdlRequest {
            raw_json: Some(r#"{"version":"0.1.0"}"#.into()),
            base64_chunks: None,
            expected_sha256_hex: None,
        })
        .unwrap();
        assert_eq!(bad_json["available"], false);
        assert_eq!(bad_json["reason"]["kind"], "parse_failed");

        let bad_b64 = parse_idl(ParseIdlRequest {
            raw_json: None,
            base64_chunks: Some(vec!["!!!not-base64!!!".into()]),
            expected_sha256_hex: None,
        })
        .unwrap();
        assert_eq!(bad_b64["available"], false);
        assert_eq!(bad_b64["reason"]["kind"], "decode_failed");
    }

    #[test]
    fn parse_idl_rejects_oversized_payload() {
        let too_big_raw = "x".repeat(MAX_IDL_BYTES + 1);
        let raw_res = parse_idl(ParseIdlRequest {
            raw_json: Some(too_big_raw),
            base64_chunks: None,
            expected_sha256_hex: None,
        })
        .unwrap();
        assert_eq!(raw_res["available"], false);
        assert_eq!(raw_res["reason"]["kind"], "fetch_failed");

        let chunk = BASE64.encode(vec![b'a'; 1024 * 1024]);
        let chunks_res = parse_idl(ParseIdlRequest {
            raw_json: None,
            base64_chunks: Some(vec![
                chunk.clone(),
                chunk.clone(),
                chunk.clone(),
                chunk.clone(),
                BASE64.encode(*b"b"),
            ]),
            expected_sha256_hex: None,
        })
        .unwrap();
        assert_eq!(chunks_res["available"], false);
        assert_eq!(chunks_res["reason"]["kind"], "fetch_failed");
    }

    #[test]
    fn search_entries_filters_case_insensitively() {
        let entries = vec![
            json!({
                "name": "amm-pool",
                "description": "swap engine",
                "authorName": "Bob",
                "author": "bob58",
                "authorHex": "11".repeat(32),
                "programId": "p1",
                "programIdHex": "22".repeat(32),
                "tags": ["DeFi", "swap"]
            }),
            json!({
                "name": "Éclair token",
                "description": "fungible",
                "authorName": "Alice",
                "author": "alice58",
                "authorHex": "33".repeat(32),
                "programId": "p2",
                "programIdHex": "44".repeat(32),
                "tags": ["assets"]
            }),
        ];

        let by_text = search_entries(SearchEntriesRequest {
            entries: entries.clone(),
            text: Some("SWAP".into()),
            author: None,
            tag: None,
        })
        .unwrap();
        assert_eq!(by_text["entries"].as_array().unwrap().len(), 1);
        assert_eq!(by_text["entries"][0]["name"], "amm-pool");

        let by_author_tag = search_entries(SearchEntriesRequest {
            entries: entries.clone(),
            text: None,
            author: Some("alice".into()),
            tag: Some("ASSETS".into()),
        })
        .unwrap();
        assert_eq!(by_author_tag["entries"].as_array().unwrap().len(), 1);
        assert_eq!(by_author_tag["entries"][0]["name"], "Éclair token");

        // Exact tag match: "ASSET" must NOT match "assets"
        let partial_tag = search_entries(SearchEntriesRequest {
            entries: entries.clone(),
            text: None,
            author: None,
            tag: Some("ASSET".into()),
        })
        .unwrap();
        assert_eq!(partial_tag["entries"].as_array().unwrap().len(), 0);

        // Unicode case folding
        let by_unicode = search_entries(SearchEntriesRequest {
            entries,
            text: Some("éclair".into()),
            author: None,
            tag: None,
        })
        .unwrap();
        assert_eq!(by_unicode["entries"].as_array().unwrap().len(), 1);
        assert_eq!(by_unicode["entries"][0]["name"], "Éclair token");
    }

    #[test]
    fn plan_register_and_update_produce_valid_borsh_and_mentions() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let tp = AccountId::new([2; 32]);

        let dep_plan = plan_register(PlanRegisterRequest {
            registry_id: reg.to_string(),
            program_id: prog.to_string(),
            signer: prog.to_string(),
            slot: 5,
            ts: 123456,
            authorize_signer: None,
            fields: serde_json::from_value(sample_fields_json()).unwrap(),
        })
        .unwrap();
        assert_eq!(dep_plan["kind"], "deployer");
        assert_eq!(dep_plan["accountIds"].as_array().unwrap().len(), 3);
        assert_eq!(
            dep_plan["accountIds"][1],
            account_id_hex(&dep_pda(&reg, &prog))
        );
        assert_eq!(
            dep_plan["accountIds"][2],
            account_id_hex(&slot_pda(&reg, 5))
        );
        assert_eq!(dep_plan["signingRequirements"], json!([true, false, false]));

        let msg_bytes: Vec<u8> = serde_json::from_value(dep_plan["message"].clone()).unwrap();
        let decoded = Message::try_from_slice(&msg_bytes).unwrap();
        assert!(matches!(
            decoded,
            Message::Register {
                slot: 5,
                ts: 123456,
                ..
            }
        ));

        let upd_plan = plan_update(PlanUpdateRequest {
            registry_id: account_id_hex(&reg),
            program_id: account_id_hex(&prog),
            signer: account_id_hex(&tp),
            ts: 234567,
            fields: serde_json::from_value(sample_fields_json()).unwrap(),
        })
        .unwrap();
        assert_eq!(upd_plan["kind"], "third_party");
        assert_eq!(upd_plan["accountIds"].as_array().unwrap().len(), 2);
        assert_eq!(
            upd_plan["accountIds"][1],
            account_id_hex(&tp_pda(&reg, &prog, &tp))
        );
        let upd_bytes: Vec<u8> = serde_json::from_value(upd_plan["message"].clone()).unwrap();
        let upd_decoded = Message::try_from_slice(&upd_bytes).unwrap();
        assert!(matches!(upd_decoded, Message::Update { ts: 234567, .. }));

        // Validation error propagated cleanly
        let mut bad_fields = sample_fields_json();
        bad_fields["name"] = json!("");
        let err = plan_update(PlanUpdateRequest {
            registry_id: account_id_hex(&reg),
            program_id: account_id_hex(&prog),
            signer: account_id_hex(&prog),
            ts: 1,
            fields: serde_json::from_value(bad_fields).unwrap(),
        })
        .unwrap_err();
        assert_eq!(err.code(), "invalid_fields");
    }
}
