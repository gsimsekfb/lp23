//! Adoption and monthly statistics computation over registry entries.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Datelike};
use lez_registry_sdk::{AccountId, Entry, Kind, ProgramHeaderInfo, VerifiedRecord, VerifiedStore};
use serde::Serialize;

/// Optional header and local verification snapshot used when `--verified` is requested.
#[derive(Debug, Clone)]
pub struct VerifiedContext {
    pub headers: HashMap<AccountId, Option<ProgramHeaderInfo>>,
    pub store: BTreeMap<String, VerifiedRecord>,
}

/// Statistics for a single UTC calendar month (`YYYY-MM`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MonthBucket {
    pub month: String,
    pub total: usize,
    pub deployer: usize,
    pub third_party: usize,
    pub distinct_programs: usize,
    pub distinct_authors: usize,
    pub with_idl: usize,
    pub with_source_claim: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locally_verified: Option<usize>,
}

/// Overall registry adoption statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegistryStats {
    pub total_entries: usize,
    pub deployer_entries: usize,
    pub third_party_entries: usize,
    pub distinct_programs: usize,
    pub distinct_authors: usize,
    pub with_idl: usize,
    pub with_source_claim: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployed_programs: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_image_id_matches_header: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locally_verified_entries: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_month: Option<Vec<MonthBucket>>,
}

/// Formats Unix epoch milliseconds as `YYYY-MM` (UTC).
#[must_use]
pub fn epoch_ms_to_yyyy_mm(ms: u64) -> String {
    let Ok(ms_i64) = i64::try_from(ms) else {
        return "unknown".to_owned();
    };
    let Some(dt) = DateTime::from_timestamp_millis(ms_i64) else {
        return "unknown".to_owned();
    };
    format!("{:04}-{:02}", dt.year(), dt.month())
}

fn has_source_claim(entry: &Entry) -> bool {
    let has_src = !entry.fields.code_cid.trim().is_empty()
        || (!entry.fields.source_url.trim().is_empty() && !entry.fields.commit.trim().is_empty());
    has_src
        && !entry.fields.build.docker_tag.trim().is_empty()
        && !entry.fields.build.manifest_path.trim().is_empty()
        && !entry.fields.build.bin_name.trim().is_empty()
}

fn is_locally_verified(entry: &Entry, ctx: &VerifiedContext) -> bool {
    let Some(Some(hdr)) = ctx.headers.get(&entry.program_id) else {
        return false;
    };
    let key = VerifiedStore::key_for(entry.program_id, &hdr.image_id);
    let Some(rec) = ctx.store.get(&key) else {
        return false;
    };
    rec.entry_author == entry.author.to_string()
        && rec.entry_kind == crate::output::kind_str(entry.kind)
}

#[derive(Default)]
struct MonthAcc {
    total: usize,
    deployer: usize,
    third_party: usize,
    programs: BTreeSet<AccountId>,
    authors: BTreeSet<AccountId>,
    with_idl: usize,
    with_source_claim: usize,
    locally_verified: usize,
}

/// Computes aggregate and optional monthly statistics over `entries`.
#[must_use]
pub fn compute_stats(
    entries: &[Entry],
    verified_ctx: Option<&VerifiedContext>,
    by_month: bool,
) -> RegistryStats {
    let mut deployer_entries = 0usize;
    let mut third_party_entries = 0usize;
    let mut programs = BTreeSet::new();
    let mut authors = BTreeSet::new();
    let mut with_idl = 0usize;
    let mut with_source_claim = 0usize;
    let mut claimed_matches = 0usize;
    let mut locally_verified_entries = 0usize;
    let mut months: BTreeMap<String, MonthAcc> = BTreeMap::new();

    for entry in entries {
        let is_deployer = entry.kind == Kind::Deployer;
        let has_idl = !entry.fields.idl_cid.trim().is_empty();
        let has_src = has_source_claim(entry);
        let verified = verified_ctx.is_some_and(|ctx| is_locally_verified(entry, ctx));

        if is_deployer {
            deployer_entries += 1;
        } else {
            third_party_entries += 1;
        }
        programs.insert(entry.program_id);
        authors.insert(entry.author);
        if has_idl {
            with_idl += 1;
        }
        if has_src {
            with_source_claim += 1;
        }
        if let Some(ctx) = verified_ctx {
            if let Some(Some(hdr)) = ctx.headers.get(&entry.program_id) {
                if entry.fields.claimed_image_id == hdr.image_id {
                    claimed_matches += 1;
                }
            }
            if verified {
                locally_verified_entries += 1;
            }
        }

        if by_month {
            let bucket = months
                .entry(epoch_ms_to_yyyy_mm(entry.registered_at_ms))
                .or_default();
            bucket.total += 1;
            if is_deployer {
                bucket.deployer += 1;
            } else {
                bucket.third_party += 1;
            }
            bucket.programs.insert(entry.program_id);
            bucket.authors.insert(entry.author);
            if has_idl {
                bucket.with_idl += 1;
            }
            if has_src {
                bucket.with_source_claim += 1;
            }
            if verified {
                bucket.locally_verified += 1;
            }
        }
    }

    let deployed_programs = verified_ctx.map(|ctx| {
        programs
            .iter()
            .filter(|pid| ctx.headers.get(pid).is_some_and(Option::is_some))
            .count()
    });

    let monthly_buckets = by_month.then(|| {
        months
            .into_iter()
            .map(|(month, acc)| MonthBucket {
                month,
                total: acc.total,
                deployer: acc.deployer,
                third_party: acc.third_party,
                distinct_programs: acc.programs.len(),
                distinct_authors: acc.authors.len(),
                with_idl: acc.with_idl,
                with_source_claim: acc.with_source_claim,
                locally_verified: verified_ctx.map(|_| acc.locally_verified),
            })
            .collect()
    });

    RegistryStats {
        total_entries: entries.len(),
        deployer_entries,
        third_party_entries,
        distinct_programs: programs.len(),
        distinct_authors: authors.len(),
        with_idl,
        with_source_claim,
        deployed_programs,
        claimed_image_id_matches_header: verified_ctx.map(|_| claimed_matches),
        locally_verified_entries: verified_ctx.map(|_| locally_verified_entries),
        by_month: monthly_buckets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lez_registry_sdk::{hash32_to_hex, BuildConfig, BuildConfigSnapshot, Fields, SourceOrigin};

    fn make_entry(
        prog: u8,
        author: u8,
        kind: Kind,
        ts_ms: u64,
        idl_cid: &str,
        code_cid: &str,
        claimed: [u8; 32],
    ) -> Entry {
        Entry {
            program_id: AccountId::new([prog; 32]),
            author: AccountId::new([author; 32]),
            kind,
            fields: Fields {
                name: format!("p-{prog}"),
                version: "0.1.0".into(),
                author_name: format!("a-{author}"),
                description: String::new(),
                tags: vec![],
                idl_cid: idl_cid.into(),
                idl_sha256: [0; 32],
                code_cid: code_cid.into(),
                source_url: String::new(),
                commit: String::new(),
                build: BuildConfig {
                    docker_tag: "r0.1.91.1".into(),
                    manifest_path: "guest/Cargo.toml".into(),
                    bin_name: "p".into(),
                },
                claimed_image_id: claimed,
            },
            registered_at_ms: ts_ms,
            updated_at_ms: ts_ms,
            slot: 0,
        }
    }

    #[test]
    fn epoch_ms_formats_utc_year_month() {
        // 2026-12-21T00:00:00Z
        assert_eq!(epoch_ms_to_yyyy_mm(1_797_811_200_000), "2026-12");
        // 2026-01-01T00:00:00Z
        assert_eq!(epoch_ms_to_yyyy_mm(1_767_225_600_000), "2026-01");
        assert_eq!(epoch_ms_to_yyyy_mm(0), "1970-01");
    }

    #[test]
    fn compute_stats_groups_by_month_and_invalidates_upgraded_program() {
        let img1 = [0x11; 32];
        let img2 = [0x22; 32];

        let jan = 1_767_225_600_000u64; // 2026-01
        let dec = 1_797_811_200_000u64; // 2026-12

        let entries = vec![
            make_entry(1, 1, Kind::Deployer, jan, "idl1", "src1", img1),
            make_entry(1, 2, Kind::ThirdParty, dec, "idl2", "", img1),
            make_entry(2, 2, Kind::Deployer, dec, "", "src2", img1),
        ];

        let mut headers = HashMap::new();
        headers.insert(
            AccountId::new([1; 32]),
            Some(ProgramHeaderInfo {
                image_id: img1,
                image_id_hex: hash32_to_hex(&img1),
                first_segment: AccountId::new([9; 32]),
                immutable: true,
            }),
        );
        // Program 2 was upgraded on chain to img2; store only has img1 -> must NOT count as verified
        headers.insert(
            AccountId::new([2; 32]),
            Some(ProgramHeaderInfo {
                image_id: img2,
                image_id_hex: hash32_to_hex(&img2),
                first_segment: AccountId::new([9; 32]),
                immutable: false,
            }),
        );

        let mut store = BTreeMap::new();
        for (prog, img) in [
            (AccountId::new([1; 32]), img1),
            (AccountId::new([2; 32]), img1),
        ] {
            store.insert(
                VerifiedStore::key_for(prog, &img),
                VerifiedRecord {
                    program_id: prog.to_string(),
                    image_id: hash32_to_hex(&img),
                    immutable: false,
                    verified_at_ms: dec,
                    source_origin: SourceOrigin::StorageCid { cid: "c".into() },
                    commit: "abc".into(),
                    build: BuildConfigSnapshot {
                        docker_tag: "r0.1.91.1".into(),
                        manifest_path: "guest/Cargo.toml".into(),
                        bin_name: "p".into(),
                    },
                    entry_author: prog.to_string(),
                    entry_kind: "deployer".into(),
                },
            );
        }

        let ctx = VerifiedContext { headers, store };
        let mut incomplete_build = make_entry(3, 3, Kind::Deployer, dec, "", "src3", [0; 32]);
        incomplete_build.fields.build.bin_name.clear();
        let mut all_entries = entries.clone();
        all_entries.push(incomplete_build);
        let stats_incomplete = compute_stats(&all_entries, Some(&ctx), false);
        assert_eq!(stats_incomplete.with_source_claim, 2);

        let stats = compute_stats(&entries, Some(&ctx), true);
        assert_eq!(stats.total_entries, 3);
        assert_eq!(stats.deployer_entries, 2);
        assert_eq!(stats.third_party_entries, 1);
        assert_eq!(stats.distinct_programs, 2);
        assert_eq!(stats.distinct_authors, 2);
        assert_eq!(stats.with_idl, 2);
        assert_eq!(stats.with_source_claim, 2);
        assert_eq!(stats.deployed_programs, Some(2));
        assert_eq!(stats.claimed_image_id_matches_header, Some(2));
        assert_eq!(stats.locally_verified_entries, Some(1));

        let buckets = stats.by_month.unwrap();
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].month, "2026-01");
        assert_eq!(buckets[0].total, 1);
        assert_eq!(buckets[0].locally_verified, Some(1));
        assert_eq!(buckets[1].month, "2026-12");
        assert_eq!(buckets[1].total, 2);
        assert_eq!(buckets[1].deployer, 1);
        assert_eq!(buckets[1].third_party, 1);
        assert_eq!(buckets[1].locally_verified, Some(0));
    }
}
