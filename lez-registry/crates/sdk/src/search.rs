//! Client-side filtering and search over enumerated registry entries.

use lee_core::account::AccountId;
use registry_core::{Entry, Kind};

/// Filter criteria for [`filter_entries`]. All populated fields are ANDed together
/// using case-insensitive matching.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// Substring matched against name, description, author_name, author AccountId,
    /// program_id AccountId, or any tag.
    pub text: Option<String>,
    /// Substring matched against `fields.author_name` or `entry.author` (base58).
    pub author: Option<String>,
    /// Exact case-insensitive match against `fields.tags`.
    pub tag: Option<String>,
}

impl SearchQuery {
    #[must_use]
    pub fn text(query: impl Into<String>) -> Self {
        Self {
            text: Some(query.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_author(mut self, author: impl Into<String>) -> Self {
        self.author = Some(author.into());
        self
    }

    #[must_use]
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = Some(tag.into());
        self
    }
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

/// Filters `entries` according to `query`.
#[must_use]
pub fn filter_entries(entries: &[Entry], query: &SearchQuery) -> Vec<Entry> {
    let text_q = query
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let author_q = query
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let tag_q = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    entries
        .iter()
        .filter(|entry| {
            if let Some(ref q) = text_q {
                let matches_text = contains_ci(&entry.fields.name, q)
                    || contains_ci(&entry.fields.description, q)
                    || contains_ci(&entry.fields.author_name, q)
                    || contains_ci(&entry.author.to_string(), q)
                    || contains_ci(&entry.program_id.to_string(), q)
                    || entry.fields.tags.iter().any(|t| contains_ci(t, q));
                if !matches_text {
                    return false;
                }
            }
            if let Some(ref q) = author_q {
                let matches_author = contains_ci(&entry.fields.author_name, q)
                    || contains_ci(&entry.author.to_string(), q);
                if !matches_author {
                    return false;
                }
            }
            if let Some(ref q) = tag_q {
                let matches_tag = entry.fields.tags.iter().any(|t| t.to_lowercase() == *q);
                if !matches_tag {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect()
}

/// Returns all third-party entries for `program_id`.
#[must_use]
pub fn filter_third_party_entries(entries: &[Entry], program_id: AccountId) -> Vec<Entry> {
    entries
        .iter()
        .filter(|e| e.program_id == program_id && e.kind == Kind::ThirdParty)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use registry_core::{BuildConfig, Fields};

    fn entry_with(name: &str, author: &str, tags: &[&str]) -> Entry {
        Entry {
            program_id: AccountId::new([1; 32]),
            author: AccountId::new([2; 32]),
            kind: Kind::Deployer,
            fields: Fields {
                name: name.into(),
                version: "0.1.0".into(),
                author_name: author.into(),
                description: String::new(),
                tags: tags.iter().map(|s| (*s).to_owned()).collect(),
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
            registered_at_ms: 0,
            updated_at_ms: 0,
            slot: 0,
        }
    }

    #[test]
    fn tag_matching_is_exact_and_unicode_case_insensitive() {
        let entries = vec![
            entry_with("Éclair Swap", "René", &["chain", "defi"]),
            entry_with("Agent", "Bot", &["ai"]),
        ];

        // Exact tag match: "ai" must NOT match "chain"
        let ai = filter_entries(&entries, &SearchQuery::default().with_tag("ai"));
        assert_eq!(ai.len(), 1);
        assert_eq!(ai[0].fields.name, "Agent");

        // Case-insensitive exact tag match
        let defi = filter_entries(&entries, &SearchQuery::default().with_tag("DEFI"));
        assert_eq!(defi.len(), 1);
        assert_eq!(defi[0].fields.name, "Éclair Swap");

        // Unicode case folding for text and author
        let by_text = filter_entries(&entries, &SearchQuery::text("éclair"));
        assert_eq!(by_text.len(), 1);
        assert_eq!(by_text[0].fields.name, "Éclair Swap");

        let by_author = filter_entries(&entries, &SearchQuery::default().with_author("rené"));
        assert_eq!(by_author.len(), 1);
        assert_eq!(by_author[0].fields.author_name, "René");
    }
}
