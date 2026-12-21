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
    /// Case-insensitive match against `fields.tags`.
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
    haystack.to_ascii_lowercase().contains(needle_lower)
}

/// Filters `entries` according to `query`.
#[must_use]
pub fn filter_entries(entries: &[Entry], query: &SearchQuery) -> Vec<Entry> {
    let text_q = query
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let author_q = query
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let tag_q = query
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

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
                let matches_tag = entry
                    .fields
                    .tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(q) || contains_ci(t, q));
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
