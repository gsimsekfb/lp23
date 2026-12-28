//! Human-readable and `--json` output formatters for the CLI.

use chrono::DateTime;
use lez_registry_sdk::{
    hash32_to_hex, Entry, IdlStatus, Kind, ProgramHeaderInfo, RegisterReceipt, ResolvedEntry,
    ResolvedProgram, UpdateReceipt, VerificationResult, VerifiedRecord,
};
use serde::Serialize;

use crate::stats::RegistryStats;

/// Formats Unix epoch milliseconds as an RFC3339 UTC timestamp string.
#[must_use]
pub fn format_epoch_ms_utc(ms: u64) -> String {
    let Ok(ms_i64) = i64::try_from(ms) else {
        return ms.to_string();
    };
    DateTime::from_timestamp_millis(ms_i64).map_or_else(|| ms.to_string(), |dt| dt.to_rfc3339())
}

#[must_use]
pub fn kind_str(kind: Kind) -> &'static str {
    match kind {
        Kind::Deployer => "deployer",
        Kind::ThirdParty => "third_party",
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildConfigJson {
    pub docker_tag: String,
    pub manifest_path: String,
    pub bin_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldsJson {
    pub name: String,
    pub version: String,
    pub author_name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub idl_cid: String,
    pub idl_sha256: String,
    pub code_cid: String,
    pub source_url: String,
    pub commit: String,
    pub build: BuildConfigJson,
    pub claimed_image_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EntryJson {
    pub program_id: String,
    pub author: String,
    pub kind: &'static str,
    pub fields: FieldsJson,
    pub registered_at_ms: u64,
    pub registered_at_utc: String,
    pub updated_at_ms: u64,
    pub updated_at_utc: String,
    pub slot: u64,
}

impl From<&Entry> for EntryJson {
    fn from(entry: &Entry) -> Self {
        Self {
            program_id: entry.program_id.to_string(),
            author: entry.author.to_string(),
            kind: kind_str(entry.kind),
            fields: FieldsJson {
                name: entry.fields.name.clone(),
                version: entry.fields.version.clone(),
                author_name: entry.fields.author_name.clone(),
                description: entry.fields.description.clone(),
                tags: entry.fields.tags.clone(),
                idl_cid: entry.fields.idl_cid.clone(),
                idl_sha256: hash32_to_hex(&entry.fields.idl_sha256),
                code_cid: entry.fields.code_cid.clone(),
                source_url: entry.fields.source_url.clone(),
                commit: entry.fields.commit.clone(),
                build: BuildConfigJson {
                    docker_tag: entry.fields.build.docker_tag.clone(),
                    manifest_path: entry.fields.build.manifest_path.clone(),
                    bin_name: entry.fields.build.bin_name.clone(),
                },
                claimed_image_id: hash32_to_hex(&entry.fields.claimed_image_id),
            },
            registered_at_ms: entry.registered_at_ms,
            registered_at_utc: format_epoch_ms_utc(entry.registered_at_ms),
            updated_at_ms: entry.updated_at_ms,
            updated_at_utc: format_epoch_ms_utc(entry.updated_at_ms),
            slot: entry.slot,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HeaderJson {
    pub image_id: String,
    pub first_segment: String,
    pub immutable: bool,
}

impl From<&ProgramHeaderInfo> for HeaderJson {
    fn from(hdr: &ProgramHeaderInfo) -> Self {
        Self {
            image_id: hdr.image_id_hex.clone(),
            first_segment: hdr.first_segment.to_string(),
            immutable: hdr.immutable,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IdlJson {
    Available {
        name: String,
        messages_count: usize,
        types_count: usize,
        raw_json: String,
    },
    Unavailable {
        reason: String,
    },
}

impl From<&IdlStatus> for IdlJson {
    fn from(status: &IdlStatus) -> Self {
        match status {
            IdlStatus::Available { raw_json, idl } => Self::Available {
                name: idl.name.clone(),
                messages_count: idl.messages.len(),
                types_count: idl.types.len(),
                raw_json: raw_json.clone(),
            },
            IdlStatus::Unavailable { reason } => Self::Unavailable {
                reason: reason.to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolveJson {
    pub program_id: String,
    pub header: Option<HeaderJson>,
    pub deployer_entry: Option<EntryJson>,
    pub third_party_entries: Vec<EntryJson>,
    pub idl: IdlJson,
    pub local_verification: Option<VerifiedRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegisterJson {
    pub tx_hash: String,
    pub block_id: u64,
    pub entry_address: String,
    pub slot: u64,
    pub kind: &'static str,
    pub ts: u64,
    pub retried_slot_race: bool,
    pub idl_cid: String,
    pub code_cid: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateJson {
    pub tx_hash: String,
    pub block_id: u64,
    pub entry_address: String,
    pub ts: u64,
    pub idl_cid: String,
    pub code_cid: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyJson {
    pub program_id: String,
    pub on_chain_image_id: String,
    pub rebuilt_image_id: String,
    pub matched: bool,
    pub immutable: bool,
    pub claimed_matches_on_chain: bool,
    pub status_message: String,
    pub source_origin: lez_registry_sdk::SourceOrigin,
    pub store_path: Option<String>,
    pub record: Option<VerifiedRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifiedListJson {
    pub store_path: String,
    pub records: Vec<VerifiedRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorJson<'a> {
    pub status: &'static str,
    pub exit_code: i32,
    pub error: &'a str,
}

pub fn print_json<T: Serialize>(value: &T) -> serde_json::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub fn print_register(receipt: &RegisterReceipt, idl_cid: &str, code_cid: &str, json: bool) {
    if json {
        let view = RegisterJson {
            tx_hash: receipt.tx_hash.to_string(),
            block_id: receipt.block_id,
            entry_address: receipt.entry_address.to_string(),
            slot: receipt.slot,
            kind: kind_str(receipt.kind),
            ts: receipt.ts,
            retried_slot_race: receipt.retried_slot_race,
            idl_cid: idl_cid.to_owned(),
            code_cid: code_cid.to_owned(),
        };
        let _ = print_json(&view);
        return;
    }
    println!("Registered {} entry", kind_str(receipt.kind));
    println!("  Entry PDA: {}", receipt.entry_address);
    println!("  Slot:      {}", receipt.slot);
    if receipt.retried_slot_race {
        println!("  Note:      retried once due to concurrent slot claim");
    }
    println!("  Tx hash:   {}", receipt.tx_hash);
    println!("  Block:     {}", receipt.block_id);
    println!(
        "  Timestamp: {} ({})",
        receipt.ts,
        format_epoch_ms_utc(receipt.ts)
    );
    if !idl_cid.is_empty() {
        println!("  IDL CID:   {idl_cid}");
    }
    if !code_cid.is_empty() {
        println!("  Code CID:  {code_cid}");
    }
}

pub fn print_update(receipt: &UpdateReceipt, idl_cid: &str, code_cid: &str, json: bool) {
    if json {
        let view = UpdateJson {
            tx_hash: receipt.tx_hash.to_string(),
            block_id: receipt.block_id,
            entry_address: receipt.entry_address.to_string(),
            ts: receipt.ts,
            idl_cid: idl_cid.to_owned(),
            code_cid: code_cid.to_owned(),
        };
        let _ = print_json(&view);
        return;
    }
    println!("Updated entry");
    println!("  Entry PDA: {}", receipt.entry_address);
    println!("  Tx hash:   {}", receipt.tx_hash);
    println!("  Block:     {}", receipt.block_id);
    println!(
        "  Timestamp: {} ({})",
        receipt.ts,
        format_epoch_ms_utc(receipt.ts)
    );
    if !idl_cid.is_empty() {
        println!("  IDL CID:   {idl_cid}");
    }
    if !code_cid.is_empty() {
        println!("  Code CID:  {code_cid}");
    }
}

fn resolve_entry_json(resolved: &ResolvedEntry) -> ResolveJson {
    let (deployer_entry, third_party_entries) = match resolved.entry.kind {
        Kind::Deployer => (Some(EntryJson::from(&resolved.entry)), Vec::new()),
        Kind::ThirdParty => (None, vec![EntryJson::from(&resolved.entry)]),
    };
    ResolveJson {
        program_id: resolved.program_id.to_string(),
        header: resolved.header.as_ref().map(HeaderJson::from),
        deployer_entry,
        third_party_entries,
        idl: IdlJson::from(&resolved.idl),
        local_verification: resolved.local_verification.clone(),
    }
}

fn print_entry_details(entry: &Entry) {
    println!(
        "Entry:    {} v{} [{}] (slot {})",
        entry.fields.name,
        entry.fields.version,
        kind_str(entry.kind),
        entry.slot
    );
    println!("Author:   {} ({})", entry.fields.author_name, entry.author);
    if !entry.fields.description.is_empty() {
        println!("Desc:     {}", entry.fields.description);
    }
    if !entry.fields.tags.is_empty() {
        println!("Tags:     {}", entry.fields.tags.join(", "));
    }
    println!(
        "Created:  {} ({})",
        format_epoch_ms_utc(entry.registered_at_ms),
        entry.registered_at_ms
    );
    println!(
        "Updated:  {} ({})",
        format_epoch_ms_utc(entry.updated_at_ms),
        entry.updated_at_ms
    );
    println!("IDL CID:  {}", entry.fields.idl_cid);
    println!("Code CID: {}", entry.fields.code_cid);
    if !entry.fields.source_url.is_empty() || !entry.fields.commit.is_empty() {
        println!(
            "Source:   {} @ {}",
            entry.fields.source_url, entry.fields.commit
        );
    }
    if !entry.fields.build.docker_tag.is_empty()
        || !entry.fields.build.manifest_path.is_empty()
        || !entry.fields.build.bin_name.is_empty()
    {
        println!(
            "Build:    tag={} manifest={} bin={}",
            entry.fields.build.docker_tag,
            entry.fields.build.manifest_path,
            entry.fields.build.bin_name
        );
    }
    if entry.fields.claimed_image_id != [0u8; 32] {
        println!(
            "Claimed:  image_id={}",
            hash32_to_hex(&entry.fields.claimed_image_id)
        );
    }
}

fn print_header_line(header: Option<&ProgramHeaderInfo>) {
    match header {
        Some(hdr) => println!(
            "Header:   image_id={} ({})",
            hdr.image_id_hex,
            if hdr.immutable {
                "immutable"
            } else {
                "upgradeable"
            }
        ),
        None => println!("Header:   not a deployed program"),
    }
}

fn print_verification_and_idl(
    local_verification: Option<&VerifiedRecord>,
    idl: &IdlStatus,
    show_idl: bool,
) {
    match local_verification {
        Some(v) => println!(
            "Verified: local match at {} ({})",
            format_epoch_ms_utc(v.verified_at_ms),
            if v.immutable {
                "immutable"
            } else {
                "verified for current code; program is upgradeable"
            }
        ),
        None => println!("Verified: not locally verified for current ImageID"),
    }

    match idl {
        IdlStatus::Available { raw_json, idl } => {
            println!(
                "IDL:      available (name={}, {} messages, {} types)",
                idl.name,
                idl.messages.len(),
                idl.types.len()
            );
            if show_idl {
                println!("{raw_json}");
            }
        }
        IdlStatus::Unavailable { reason } => {
            println!("IDL:      unavailable ({reason})");
        }
    }
}

pub fn print_resolved_entry(resolved: &ResolvedEntry, show_idl: bool, json: bool) {
    if json {
        let _ = print_json(&resolve_entry_json(resolved));
        return;
    }

    println!("Program:  {}", resolved.program_id);
    print_header_line(resolved.header.as_ref());
    print_entry_details(&resolved.entry);
    print_verification_and_idl(
        resolved.local_verification.as_ref(),
        &resolved.idl,
        show_idl,
    );
}

pub fn print_resolved(
    resolved: &ResolvedProgram,
    third_party: &[Entry],
    show_idl: bool,
    json: bool,
) {
    if json {
        let view = ResolveJson {
            program_id: resolved.program_id.to_string(),
            header: resolved.header.as_ref().map(HeaderJson::from),
            deployer_entry: resolved.deployer_entry.as_ref().map(EntryJson::from),
            third_party_entries: third_party.iter().map(EntryJson::from).collect(),
            idl: IdlJson::from(&resolved.idl),
            local_verification: resolved.local_verification.clone(),
        };
        let _ = print_json(&view);
        return;
    }

    println!("Program:  {}", resolved.program_id);
    print_header_line(resolved.header.as_ref());

    match &resolved.deployer_entry {
        Some(entry) => print_entry_details(entry),
        None => println!("Entry:    no deployer entry registered"),
    }

    print_verification_and_idl(
        resolved.local_verification.as_ref(),
        &resolved.idl,
        show_idl,
    );

    if !third_party.is_empty() {
        println!("\nThird-party entries ({}):", third_party.len());
        print_entries_table(third_party);
    }
}

pub fn print_entries(entries: &[Entry], json: bool) {
    if json {
        let view: Vec<EntryJson> = entries.iter().map(EntryJson::from).collect();
        let _ = print_json(&view);
        return;
    }
    if entries.is_empty() {
        println!("No entries found.");
        return;
    }
    print_entries_table(entries);
}

fn print_entries_table(entries: &[Entry]) {
    println!(
        "{:<4} {:<11} {:<20} {:<10} {:<18} PROGRAM_ID",
        "SLOT", "KIND", "NAME", "VERSION", "AUTHOR"
    );
    for entry in entries {
        let author = if entry.fields.author_name.is_empty() {
            truncate(&entry.author.to_string(), 16)
        } else {
            truncate(&entry.fields.author_name, 16)
        };
        println!(
            "{:<4} {:<11} {:<20} {:<10} {:<18} {}",
            entry.slot,
            kind_str(entry.kind),
            truncate(&entry.fields.name, 18),
            truncate(&entry.fields.version, 9),
            author,
            entry.program_id,
        );
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 1 {
        let mut short: String = s.chars().take(max_chars - 1).collect();
        short.push('~');
        short
    } else {
        collected
    }
}

pub fn print_verify(result: &VerificationResult, store_path: Option<&str>, json: bool) {
    let status_message = result.status_message();
    if json {
        let view = VerifyJson {
            program_id: result.program_id.to_string(),
            on_chain_image_id: result.on_chain_image_id_hex.clone(),
            rebuilt_image_id: result.rebuilt_image_id_hex.clone(),
            matched: result.matched,
            immutable: result.immutable,
            claimed_matches_on_chain: result.claimed_matches_on_chain,
            status_message,
            source_origin: result.source_origin.clone(),
            store_path: store_path.map(str::to_owned),
            record: result.record.clone(),
        };
        let _ = print_json(&view);
        return;
    }

    println!("Program:  {}", result.program_id);
    println!("On-chain: {}", result.on_chain_image_id_hex);
    println!("Rebuilt:  {}", result.rebuilt_image_id_hex);
    println!(
        "Claimed:  {}",
        if result.claimed_matches_on_chain {
            "matches on-chain header"
        } else {
            "differs from on-chain header"
        }
    );
    println!("Result:   {status_message}");
    if result.record.is_some() {
        if let Some(p) = store_path {
            println!("Saved:    {p}");
        }
    }
}

pub fn print_verified_list(store_path: &str, records: &[VerifiedRecord], json: bool) {
    if json {
        let view = VerifiedListJson {
            store_path: store_path.to_owned(),
            records: records.to_vec(),
        };
        let _ = print_json(&view);
        return;
    }
    println!("Verified store: {store_path}");
    if records.is_empty() {
        println!("No locally verified programs.");
        return;
    }
    println!(
        "{:<44} {:<18} {:<12} VERIFIED_AT_UTC",
        "PROGRAM_ID", "IMAGE_ID", "STATUS"
    );
    for rec in records {
        let short_img = if rec.image_id.chars().count() > 16 {
            format!("{}..", rec.image_id.chars().take(14).collect::<String>())
        } else {
            rec.image_id.clone()
        };
        let status = if rec.immutable {
            "immutable"
        } else {
            "upgradeable"
        };
        println!(
            "{:<44} {:<18} {:<12} {}",
            rec.program_id,
            short_img,
            status,
            format_epoch_ms_utc(rec.verified_at_ms)
        );
    }
}

pub fn print_stats(stats: &RegistryStats, json: bool) {
    if json {
        let _ = print_json(stats);
        return;
    }
    println!("Total entries:      {}", stats.total_entries);
    println!("  Deployer:         {}", stats.deployer_entries);
    println!("  Third-party:      {}", stats.third_party_entries);
    println!("Distinct programs:  {}", stats.distinct_programs);
    println!("Distinct authors:   {}", stats.distinct_authors);
    println!("With IDL CID:       {}", stats.with_idl);
    println!("With source claim:  {}", stats.with_source_claim);
    if let Some(d) = stats.deployed_programs {
        println!("Deployed on-chain:  {d}");
    }
    if let Some(c) = stats.claimed_image_id_matches_header {
        println!("Claimed ID matches: {c}");
    }
    if let Some(v) = stats.locally_verified_entries {
        println!("Locally verified:   {v}");
    }

    if let Some(months) = &stats.by_month {
        println!();
        if months.is_empty() {
            println!("No monthly buckets.");
            return;
        }
        let show_ver = stats.locally_verified_entries.is_some();
        if show_ver {
            println!(
                "{:<8} {:>5} {:>8} {:>6} {:>8} {:>7} {:>5} {:>6} {:>8}",
                "MONTH",
                "TOTAL",
                "DEPLOYER",
                "3P",
                "PROGRAMS",
                "AUTHORS",
                "IDL",
                "SOURCE",
                "VERIFIED"
            );
        } else {
            println!(
                "{:<8} {:>5} {:>8} {:>6} {:>8} {:>7} {:>5} {:>6}",
                "MONTH", "TOTAL", "DEPLOYER", "3P", "PROGRAMS", "AUTHORS", "IDL", "SOURCE"
            );
        }
        for b in months {
            if show_ver {
                println!(
                    "{:<8} {:>5} {:>8} {:>6} {:>8} {:>7} {:>5} {:>6} {:>8}",
                    b.month,
                    b.total,
                    b.deployer,
                    b.third_party,
                    b.distinct_programs,
                    b.distinct_authors,
                    b.with_idl,
                    b.with_source_claim,
                    b.locally_verified.unwrap_or(0)
                );
            } else {
                println!(
                    "{:<8} {:>5} {:>8} {:>6} {:>8} {:>7} {:>5} {:>6}",
                    b.month,
                    b.total,
                    b.deployer,
                    b.third_party,
                    b.distinct_programs,
                    b.distinct_authors,
                    b.with_idl,
                    b.with_source_claim
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lez_registry_sdk::{AccountId, BuildConfig, Fields};

    #[test]
    fn entry_json_serializes_hex_hashes_and_rfc3339_timestamps() {
        let entry = Entry {
            program_id: AccountId::new([1; 32]),
            author: AccountId::new([2; 32]),
            kind: Kind::ThirdParty,
            fields: Fields {
                name: "demo".into(),
                version: "0.1.0".into(),
                author_name: "alice".into(),
                description: "desc".into(),
                tags: vec!["defi".into()],
                idl_cid: "cid1".into(),
                idl_sha256: [0xab; 32],
                code_cid: "cid2".into(),
                source_url: "https://example.com/repo".into(),
                commit: "deadbeef".into(),
                build: BuildConfig {
                    docker_tag: "r0.1.91.1".into(),
                    manifest_path: "guest/Cargo.toml".into(),
                    bin_name: "demo".into(),
                },
                claimed_image_id: [0xcd; 32],
            },
            registered_at_ms: 1_767_225_600_000,
            updated_at_ms: 1_767_225_660_000,
            slot: 3,
        };

        let val = serde_json::to_value(EntryJson::from(&entry)).unwrap();
        assert_eq!(val["kind"], "third_party");
        assert_eq!(val["slot"], 3);
        assert_eq!(val["fields"]["idl_sha256"], "ab".repeat(32));
        assert_eq!(val["fields"]["claimed_image_id"], "cd".repeat(32));
        assert_eq!(val["registered_at_utc"], "2026-01-01T00:00:00+00:00");
        assert_eq!(val["updated_at_utc"], "2026-01-01T00:01:00+00:00");
    }

    #[test]
    fn resolve_entry_json_keeps_third_party_out_of_deployer_entry() {
        let entry = Entry {
            program_id: AccountId::new([1; 32]),
            author: AccountId::new([2; 32]),
            kind: Kind::ThirdParty,
            fields: Fields {
                name: "tp-demo".into(),
                version: "0.1.0".into(),
                author_name: "bob".into(),
                description: "desc".into(),
                tags: vec![],
                idl_cid: String::new(),
                idl_sha256: [0; 32],
                code_cid: String::new(),
                source_url: String::new(),
                commit: String::new(),
                build: BuildConfig {
                    docker_tag: String::new(),
                    manifest_path: String::new(),
                    bin_name: String::new(),
                },
                claimed_image_id: [0; 32],
            },
            registered_at_ms: 10,
            updated_at_ms: 10,
            slot: 1,
        };
        let resolved = ResolvedEntry {
            program_id: entry.program_id,
            header: None,
            entry,
            idl: IdlStatus::Unavailable {
                reason: lez_registry_sdk::IdlUnavailableReason::MissingCid,
            },
            local_verification: None,
        };
        let val = serde_json::to_value(resolve_entry_json(&resolved)).unwrap();
        assert!(val["deployer_entry"].is_null());
        assert_eq!(val["third_party_entries"].as_array().unwrap().len(), 1);
        assert_eq!(val["third_party_entries"][0]["kind"], "third_party");
    }
}
