//! Length caps keeping an `Entry` at about 1 KiB.
pub const MAX_NAME: usize = 64;
pub const MAX_VERSION: usize = 32;
pub const MAX_AUTHOR_NAME: usize = 64;
pub const MAX_DESCRIPTION: usize = 280;
pub const MAX_TAGS: usize = 5;
pub const MAX_TAG: usize = 24;
pub const MAX_CID: usize = 128;
pub const MAX_SOURCE_URL: usize = 200;
pub const MAX_COMMIT: usize = 64;
pub const MAX_BUILD_FIELD: usize = 128;
/// Validity window for `registered_at_ms` / `updated_at_ms` (10 minutes).
pub const TS_WINDOW_MS: u64 = 10 * 60 * 1000;
