//! Local source verification and persistent `verified.json` store.
//!
//! Verification fetches the source tarball from Logos Storage (`code_cid`, with optional git
//! fallback to `source_url` + `commit`), runs `cargo risczero build` inside the pinned
//! `RISC0_DOCKER_CONTAINER_TAG` container with `--locked` (`Cargo.lock`), computes the resulting
//! `ImageID`, and compares it against the **on-chain program-loader header** `image_id` (not the
//! entry's `claimed_image_id`).
//!
//! Note on `cargo risczero build` (v3.1.0): the container build invokes `cargo fetch --locked`
//! before `cargo build --release --locked` and does not expose `--network=none`. Locking all
//! dependency versions via `Cargo.lock` and pinning `RISC0_DOCKER_CONTAINER_TAG` limits drift;
//! build-script (`build.rs`) provenance caveats remain documented in `docs/DESIGN.md`.

use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use flate2::read::GzDecoder;
use lee::program::Program;
use lee_core::account::AccountId;
use registry_core::{BuildConfig, Entry, Hash32, Kind};
use serde::{Deserialize, Serialize};
use tar::{Archive, EntryType};
use tempfile::tempdir;
use tokio::process::Command;

use crate::{
    address::{hash32_to_hex, program_id_to_hash32},
    error::{Result, SdkError},
    rpc::{read_program_header, SequencerRpc},
    storage::StorageClient,
};

/// Where the verified source code was obtained from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceOrigin {
    StorageCid { cid: String },
    Git { url: String, commit: String },
}

/// Snapshot of the build configuration recorded in `verified.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildConfigSnapshot {
    pub docker_tag: String,
    pub manifest_path: String,
    pub bin_name: String,
}

impl From<&BuildConfig> for BuildConfigSnapshot {
    fn from(cfg: &BuildConfig) -> Self {
        Self {
            docker_tag: cfg.docker_tag.clone(),
            manifest_path: cfg.manifest_path.clone(),
            bin_name: cfg.bin_name.clone(),
        }
    }
}

/// Entry persisted in `~/.config/lez-registry/verified.json`, keyed by `(program_id, image_id)`.
///
/// Keying by both `program_id` and `image_id` ensures that upgrading a mutable program
/// automatically invalidates the prior verification record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedRecord {
    pub program_id: String,
    pub image_id: String,
    pub immutable: bool,
    pub verified_at_ms: u64,
    pub source_origin: SourceOrigin,
    pub commit: String,
    pub build: BuildConfigSnapshot,
    pub entry_author: String,
    pub entry_kind: String,
}

/// Local store for verified program marks (`verified.json`).
#[derive(Debug, Clone)]
pub struct VerifiedStore {
    path: PathBuf,
}

impl VerifiedStore {
    /// Returns the default store path:
    /// `$XDG_CONFIG_HOME/lez-registry/verified.json` or `$HOME/.config/lez-registry/verified.json`.
    pub fn default_path() -> Result<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed)
                    .join("lez-registry")
                    .join("verified.json"));
            }
        }
        let home = std::env::var("HOME").map_err(|_| {
            SdkError::Verify("neither XDG_CONFIG_HOME nor HOME is set for verified.json".into())
        })?;
        Ok(PathBuf::from(home)
            .join(".config")
            .join("lez-registry")
            .join("verified.json"))
    }

    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn open_default() -> Result<Self> {
        Ok(Self::open(Self::default_path()?))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn key_for(program_id: AccountId, image_id: &Hash32) -> String {
        format!("{program_id}:{}", hash32_to_hex(image_id))
    }

    /// Loads all stored verification records; returns an empty map if the file does not exist yet.
    pub fn load(&self) -> Result<BTreeMap<String, VerifiedRecord>> {
        match std::fs::read_to_string(&self.path) {
            Ok(raw) => {
                if raw.trim().is_empty() {
                    return Ok(BTreeMap::new());
                }
                serde_json::from_str(&raw).map_err(|e| {
                    SdkError::Decode(format!(
                        "failed to parse verified store {}: {e}",
                        self.path.display()
                    ))
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(SdkError::Io(e)),
        }
    }

    /// Looks up the verification record for the exact `(program_id, image_id)` pair.
    pub fn get(&self, program_id: AccountId, image_id: &Hash32) -> Result<Option<VerifiedRecord>> {
        let map = self.load()?;
        Ok(map.get(&Self::key_for(program_id, image_id)).cloned())
    }

    /// Lists all locally verified records in deterministic key order.
    pub fn list(&self) -> Result<Vec<VerifiedRecord>> {
        Ok(self.load()?.into_values().collect())
    }

    /// Atomically inserts or updates a verification record in `verified.json`.
    pub fn record(&self, rec: VerifiedRecord) -> Result<()> {
        let mut map = self.load()?;
        let key = format!("{}:{}", rec.program_id, rec.image_id);
        map.insert(key, rec);

        let parent = self.path.parent().ok_or_else(|| {
            SdkError::Verify(format!(
                "verified store path {} has no parent directory",
                self.path.display()
            ))
        })?;
        std::fs::create_dir_all(parent)?;

        let json = serde_json::to_string_pretty(&map)
            .map_err(|e| SdkError::Verify(format!("failed to serialize verified store: {e}")))?;

        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut tmp, json.as_bytes())?;
        std::io::Write::write_all(&mut tmp, b"\n")?;
        tmp.persist(&self.path).map_err(|e| SdkError::Io(e.error))?;
        Ok(())
    }
}

/// Options controlling [`verify_entry`] / [`crate::RegistryClient::verify`].
#[derive(Debug, Clone)]
pub struct VerifyOptions {
    /// Custom `verified.json` path (defaults to [`VerifiedStore::default_path`]).
    pub store_path: Option<PathBuf>,
    /// Allow falling back to `source_url` + `commit` if `code_cid` is missing or download fails.
    pub allow_git_fallback: bool,
    /// Parallel cargo build jobs for `cargo risczero build` (default `4`).
    ///
    /// Configures `[build].jobs` in `.cargo/config.toml` inside the temporary Docker build
    /// context (since `cargo risczero build` does not forward `CARGO_BUILD_JOBS` into the
    /// container) and also sets `CARGO_BUILD_JOBS` on the host command.
    pub build_jobs: u32,
    /// Whether to persist a matching verification into `verified.json`.
    pub write_store: bool,
}

impl Default for VerifyOptions {
    fn default() -> Self {
        Self {
            store_path: None,
            allow_git_fallback: true,
            build_jobs: 4,
            write_store: true,
        }
    }
}

/// Outcome of rebuilding a program's source and comparing against its on-chain header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationResult {
    pub program_id: AccountId,
    pub on_chain_image_id: Hash32,
    pub on_chain_image_id_hex: String,
    pub rebuilt_image_id: Hash32,
    pub rebuilt_image_id_hex: String,
    pub matched: bool,
    pub immutable: bool,
    pub claimed_matches_on_chain: bool,
    pub source_origin: SourceOrigin,
    pub record: Option<VerifiedRecord>,
}

impl VerificationResult {
    /// Human-readable verification summary highlighting upgradeability when mutable.
    #[must_use]
    pub fn status_message(&self) -> String {
        if !self.matched {
            format!(
                "MISMATCH: rebuilt ImageID {} does not match on-chain header {}",
                self.rebuilt_image_id_hex, self.on_chain_image_id_hex
            )
        } else if self.immutable {
            format!(
                "verified (immutable, ImageID {})",
                self.on_chain_image_id_hex
            )
        } else {
            format!(
                "verified for current code; program is upgradeable (ImageID {})",
                self.on_chain_image_id_hex
            )
        }
    }
}

/// Computes the canonical 32-byte `ImageID` from an R0BF `.bin` program binary.
pub fn compute_image_id(bin_bytes: &[u8]) -> Result<Hash32> {
    let program = Program::new(bin_bytes.to_vec().into())
        .map_err(|e| SdkError::Verify(format!("invalid RISC0 program binary: {e:?}")))?;
    Ok(program_id_to_hash32(&program.id()))
}

/// Validates that `cfg` contains safe, non-escaping docker tag, manifest path, and binary name.
pub fn validate_build_config(cfg: &BuildConfig) -> Result<()> {
    let tag = cfg.docker_tag.trim();
    if tag.is_empty()
        || tag.starts_with('-')
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(SdkError::Validation(format!(
            "invalid build docker_tag '{}'",
            cfg.docker_tag
        )));
    }

    let manifest = cfg.manifest_path.trim();
    if manifest.is_empty() || manifest.contains('\0') || manifest.contains('\\') {
        return Err(SdkError::Validation(format!(
            "invalid build manifest_path '{}'",
            cfg.manifest_path
        )));
    }
    let manifest_p = Path::new(manifest);
    if manifest_p.is_absolute()
        || manifest_p.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(SdkError::Validation(format!(
            "manifest_path must be relative without '..': '{}'",
            cfg.manifest_path
        )));
    }

    let bin = cfg.bin_name.trim();
    if bin.is_empty()
        || bin.contains('/')
        || bin.contains('\\')
        || bin.contains("..")
        || bin.contains('\0')
    {
        return Err(SdkError::Validation(format!(
            "invalid build bin_name '{}'",
            cfg.bin_name
        )));
    }
    Ok(())
}

/// Unpacks a `.tar.gz` (or plain `.tar`) archive into `dest_dir`, rejecting path traversal,
/// absolute paths, symlinks, and hardlinks.
pub fn extract_tar_gz_safe(archive_bytes: &[u8], dest_dir: &Path) -> Result<()> {
    if archive_bytes.is_empty() {
        return Err(SdkError::Verify("source archive is empty".into()));
    }
    if archive_bytes.starts_with(&[0x1f, 0x8b]) {
        let gz = GzDecoder::new(archive_bytes);
        unpack_tar_safe(gz, dest_dir)
    } else {
        unpack_tar_safe(archive_bytes, dest_dir)
    }
}

fn unpack_tar_safe<R: Read>(reader: R, dest_dir: &Path) -> Result<()> {
    let mut archive = Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|e| SdkError::Verify(format!("invalid tar archive: {e}")))?;

    for entry_res in entries {
        let mut entry =
            entry_res.map_err(|e| SdkError::Verify(format!("reading tar entry failed: {e}")))?;
        let entry_type = entry.header().entry_type();
        let rel_path = entry
            .path()
            .map_err(|e| SdkError::Verify(format!("invalid tar entry path: {e}")))?
            .into_owned();

        // Skip pax global headers / git archive commit metadata comments.
        if matches!(
            entry_type,
            EntryType::XGlobalHeader | EntryType::XHeader | EntryType::GNULongName
        ) {
            continue;
        }

        if rel_path.is_absolute() {
            return Err(SdkError::Verify(format!(
                "tar archive contains absolute path '{}'",
                rel_path.display()
            )));
        }
        let mut clean_rel = PathBuf::new();
        for comp in rel_path.components() {
            match comp {
                Component::Normal(part) => clean_rel.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(SdkError::Verify(format!(
                        "tar archive contains unsafe path '{}'",
                        rel_path.display()
                    )));
                }
            }
        }
        if clean_rel.as_os_str().is_empty() {
            continue;
        }

        let target = dest_dir.join(&clean_rel);
        match entry_type {
            EntryType::Directory => {
                std::fs::create_dir_all(&target)?;
            }
            EntryType::Regular | EntryType::Continuous => {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let mut out = File::create(&target)?;
                std::io::copy(&mut entry, &mut out)?;
            }
            other => {
                return Err(SdkError::Verify(format!(
                    "tar archive contains unsupported entry type {other:?} at '{}'",
                    rel_path.display()
                )));
            }
        }
    }
    Ok(())
}

fn validate_git_arg(label: &str, value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
        return Err(SdkError::Validation(format!("invalid {label} '{value}'")));
    }
    Ok(trimmed.to_owned())
}

async fn fetch_source_to_dir<S: StorageClient + ?Sized>(
    storage: &S,
    entry: &Entry,
    src_dir: &Path,
    allow_git_fallback: bool,
) -> Result<SourceOrigin> {
    let cid = entry.fields.code_cid.trim();
    let mut storage_err: Option<SdkError> = None;

    if !cid.is_empty() {
        match storage.download(cid).await {
            Ok(bytes) => {
                extract_tar_gz_safe(&bytes, src_dir)?;
                return Ok(SourceOrigin::StorageCid {
                    cid: cid.to_owned(),
                });
            }
            Err(e) => {
                storage_err = Some(e);
            }
        }
    }

    if !allow_git_fallback {
        return Err(storage_err.unwrap_or_else(|| {
            SdkError::Verify("entry has no code_cid and git fallback is disabled".into())
        }));
    }

    let url = entry.fields.source_url.trim();
    let commit = entry.fields.commit.trim();
    if url.is_empty() || commit.is_empty() {
        let base = storage_err
            .map(|e| format!("storage fetch failed ({e}); "))
            .unwrap_or_default();
        return Err(SdkError::Verify(format!(
            "{base}no source_url + commit available for git fallback"
        )));
    }

    let url = validate_git_arg("source_url", url)?;
    let commit = validate_git_arg("commit", commit)?;

    let clone_out = Command::new("git")
        .arg("clone")
        .arg("--no-checkout")
        .arg("--")
        .arg(&url)
        .arg(src_dir)
        .output()
        .await?;
    if !clone_out.status.success() {
        return Err(SdkError::Verify(format!(
            "git clone '{url}' failed: {}",
            String::from_utf8_lossy(&clone_out.stderr).trim()
        )));
    }

    let checkout_out = Command::new("git")
        .arg("-C")
        .arg(src_dir)
        .arg("checkout")
        .arg("--detach")
        .arg(&commit)
        .output()
        .await?;
    if !checkout_out.status.success() {
        return Err(SdkError::Verify(format!(
            "git checkout '{commit}' failed: {}",
            String::from_utf8_lossy(&checkout_out.stderr).trim()
        )));
    }

    Ok(SourceOrigin::Git { url, commit })
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn set_cargo_build_jobs_toml(existing: &str, jobs: u32) -> String {
    let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();
    let mut seen_any_table = false;
    let mut in_build_section = false;
    let mut build_header_idx: Option<usize> = None;
    let mut build_jobs_idx: Option<usize> = None;
    let mut top_level_build_jobs_idx: Option<usize> = None;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = strip_toml_comment(line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            seen_any_table = true;
            if trimmed.starts_with("[[") {
                in_build_section = false;
            } else {
                let table_name = trimmed[1..trimmed.len() - 1].trim();
                if table_name == "build" {
                    build_header_idx = Some(idx);
                    in_build_section = true;
                } else {
                    in_build_section = false;
                }
            }
        } else if let Some((key, _)) = trimmed.split_once('=') {
            let key = key.trim();
            if in_build_section && key == "jobs" {
                build_jobs_idx = Some(idx);
            } else if !seen_any_table && key == "build.jobs" {
                top_level_build_jobs_idx = Some(idx);
            }
        }
    }

    if let Some(header_idx) = build_header_idx {
        if let Some(jobs_idx) = build_jobs_idx {
            lines[jobs_idx] = format!("jobs = {jobs}");
        } else {
            lines.insert(header_idx + 1, format!("jobs = {jobs}"));
        }
    } else if let Some(jobs_idx) = top_level_build_jobs_idx {
        lines[jobs_idx] = format!("build.jobs = {jobs}");
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("[build]".to_owned());
        lines.push(format!("jobs = {jobs}"));
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn configure_docker_cargo_jobs(src_dir: &Path, jobs: u32) -> Result<()> {
    let cargo_dir = src_dir.join(".cargo");
    let config_toml = cargo_dir.join("config.toml");
    let legacy_config = cargo_dir.join("config");
    let target_path = if !config_toml.exists() && legacy_config.exists() {
        legacy_config
    } else {
        config_toml
    };

    std::fs::create_dir_all(&cargo_dir)?;
    let existing = match std::fs::read_to_string(&target_path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(SdkError::Io(e)),
    };
    let updated = set_cargo_build_jobs_toml(&existing, jobs);
    std::fs::write(&target_path, updated)?;
    Ok(())
}

/// Rebuilds `entry`'s recorded source in the pinned RISC0 Docker container, compares its
/// `ImageID` against the on-chain program-loader header, and optionally writes `verified.json`.
pub async fn verify_entry<R: SequencerRpc + ?Sized, S: StorageClient + ?Sized>(
    rpc: &R,
    storage: &S,
    entry: &Entry,
    opts: &VerifyOptions,
) -> Result<VerificationResult> {
    let header = read_program_header(rpc, entry.program_id)
        .await?
        .ok_or(SdkError::ProgramNotDeployed(entry.program_id))?;

    validate_build_config(&entry.fields.build)?;

    let src_tmp = tempdir()?;
    let target_tmp = tempdir()?;
    let src_dir = src_tmp.path();
    let target_dir = target_tmp.path();

    let source_origin =
        fetch_source_to_dir(storage, entry, src_dir, opts.allow_git_fallback).await?;

    let manifest_rel = entry.fields.build.manifest_path.trim();
    let manifest_abs = src_dir.join(manifest_rel);
    if !manifest_abs.is_file() {
        return Err(SdkError::Verify(format!(
            "manifest path '{manifest_rel}' does not exist in fetched source"
        )));
    }

    let jobs_num = opts.build_jobs.max(1);
    configure_docker_cargo_jobs(src_dir, jobs_num)?;
    let jobs = jobs_num.to_string();
    let docker_tag = entry.fields.build.docker_tag.trim();
    let bin_name = entry.fields.build.bin_name.trim();

    let output = Command::new("cargo")
        .arg("risczero")
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest_abs)
        .current_dir(src_dir)
        .env("RISC0_DOCKER_CONTAINER_TAG", docker_tag)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_BUILD_JOBS", &jobs)
        .output()
        .await?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(SdkError::Verify(format!(
            "cargo risczero build failed (tag={docker_tag}, manifest={manifest_rel}):\n{}\n{}",
            stdout.trim(),
            stderr.trim()
        )));
    }

    let bin_path = target_dir
        .join("riscv32im-risc0-zkvm-elf")
        .join("docker")
        .join(format!("{bin_name}.bin"));
    let bin_bytes = std::fs::read(&bin_path).map_err(|e| {
        SdkError::Verify(format!(
            "expected built binary at {} not found: {e}",
            bin_path.display()
        ))
    })?;

    let rebuilt_image_id = compute_image_id(&bin_bytes)?;
    let rebuilt_image_id_hex = hash32_to_hex(&rebuilt_image_id);
    let matched = rebuilt_image_id == header.image_id;
    let claimed_matches_on_chain = entry.fields.claimed_image_id == header.image_id;

    let record = if matched && opts.write_store {
        let rec = VerifiedRecord {
            program_id: entry.program_id.to_string(),
            image_id: header.image_id_hex.clone(),
            immutable: header.immutable,
            verified_at_ms: now_epoch_ms(),
            source_origin: source_origin.clone(),
            commit: entry.fields.commit.clone(),
            build: BuildConfigSnapshot::from(&entry.fields.build),
            entry_author: entry.author.to_string(),
            entry_kind: match entry.kind {
                Kind::Deployer => "deployer".to_owned(),
                Kind::ThirdParty => "third_party".to_owned(),
            },
        };
        let store = match &opts.store_path {
            Some(p) => VerifiedStore::open(p),
            None => VerifiedStore::open_default()?,
        };
        store.record(rec.clone())?;
        Some(rec)
    } else {
        None
    };

    Ok(VerificationResult {
        program_id: entry.program_id,
        on_chain_image_id: header.image_id,
        on_chain_image_id_hex: header.image_id_hex,
        rebuilt_image_id,
        rebuilt_image_id_hex,
        matched,
        immutable: header.immutable,
        claimed_matches_on_chain,
        source_origin,
        record,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    use tar::Builder;

    #[test]
    fn compute_image_id_matches_stage1_guest_if_present() {
        let bin_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin");
        if !bin_path.exists() {
            return;
        }
        let expected = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../idl/registry.image-id"),
        )
        .expect("read idl/registry.image-id");
        let bytes = std::fs::read(&bin_path).unwrap();
        let id = compute_image_id(&bytes).unwrap();
        assert_eq!(hash32_to_hex(&id), expected.trim());
    }

    #[test]
    fn build_config_validation_rejects_unsafe_inputs() {
        let valid = BuildConfig {
            docker_tag: "r0.1.91.1".into(),
            manifest_path: "programs/registry/guest/Cargo.toml".into(),
            bin_name: "registry".into(),
        };
        validate_build_config(&valid).unwrap();

        let mut bad = valid.clone();
        bad.manifest_path = "../evil/Cargo.toml".into();
        assert!(validate_build_config(&bad).is_err());

        let mut bad = valid.clone();
        bad.manifest_path = "/abs/Cargo.toml".into();
        assert!(validate_build_config(&bad).is_err());

        let mut bad = valid.clone();
        bad.bin_name = "dir/bin".into();
        assert!(validate_build_config(&bad).is_err());

        let mut bad = valid;
        bad.docker_tag = "--flag".into();
        assert!(validate_build_config(&bad).is_err());
    }

    #[test]
    fn extract_tar_gz_safe_unpacks_clean_and_rejects_traversal_and_symlinks() {
        // Clean archive
        let mut buf = Vec::new();
        {
            let enc = GzEncoder::new(&mut buf, Compression::default());
            let mut tar = Builder::new(enc);
            let data = b"hello world";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            tar.append_data(&mut hdr, "dir/file.txt", &data[..])
                .unwrap();
            tar.finish().unwrap();
        }
        let dest = tempdir().unwrap();
        extract_tar_gz_safe(&buf, dest.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.path().join("dir/file.txt")).unwrap(),
            "hello world"
        );

        // Path traversal archive (write raw header bytes to bypass tar crate's own path check)
        let mut evil_buf = Vec::new();
        {
            let mut hdr = tar::Header::new_gnu();
            let path_bytes = b"../evil.txt";
            hdr.as_gnu_mut().unwrap().name[..path_bytes.len()].copy_from_slice(path_bytes);
            hdr.set_size(3);
            hdr.set_mode(0o644);
            hdr.set_entry_type(EntryType::Regular);
            hdr.set_cksum();
            let enc = GzEncoder::new(&mut evil_buf, Compression::default());
            let mut gz = enc;
            gz.write_all(hdr.as_bytes()).unwrap();
            let mut block = [0u8; 512];
            block[..3].copy_from_slice(b"bad");
            gz.write_all(&block).unwrap();
            gz.write_all(&[0u8; 1024]).unwrap();
            gz.finish().unwrap();
        }
        let dest2 = tempdir().unwrap();
        assert!(extract_tar_gz_safe(&evil_buf, dest2.path()).is_err());

        // Symlink archive
        let mut sym_buf = Vec::new();
        {
            let enc = GzEncoder::new(&mut sym_buf, Compression::default());
            let mut tar = Builder::new(enc);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(EntryType::Symlink);
            hdr.set_size(0);
            hdr.set_mode(0o777);
            hdr.set_link_name("/etc/passwd").unwrap();
            hdr.set_cksum();
            tar.append_data(&mut hdr, "link", std::io::empty()).unwrap();
            tar.finish().unwrap();
        }
        let dest3 = tempdir().unwrap();
        assert!(extract_tar_gz_safe(&sym_buf, dest3.path()).is_err());
    }

    #[test]
    fn verified_store_invalidates_on_image_id_change() {
        let dir = tempdir().unwrap();
        let store = VerifiedStore::open(dir.path().join("verified.json"));

        let prog = AccountId::new([5; 32]);
        let img1 = [0x11; 32];
        let img2 = [0x22; 32];

        assert!(store.get(prog, &img1).unwrap().is_none());

        let rec = VerifiedRecord {
            program_id: prog.to_string(),
            image_id: hash32_to_hex(&img1),
            immutable: false,
            verified_at_ms: 12345,
            source_origin: SourceOrigin::StorageCid { cid: "cid1".into() },
            commit: "abc".into(),
            build: BuildConfigSnapshot {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "guest/Cargo.toml".into(),
                bin_name: "prog".into(),
            },
            entry_author: prog.to_string(),
            entry_kind: "deployer".into(),
        };
        store.record(rec.clone()).unwrap();

        assert_eq!(store.get(prog, &img1).unwrap(), Some(rec));
        // Upgrade changes on-chain image_id -> previous verification does not match!
        assert!(store.get(prog, &img2).unwrap().is_none());
        assert_eq!(store.list().unwrap().len(), 1);
    }

    #[test]
    fn set_cargo_build_jobs_toml_handles_all_cases() {
        assert_eq!(set_cargo_build_jobs_toml("", 4), "[build]\njobs = 4\n");

        let build_no_jobs =
            "[build]\ntarget = \"riscv32im-risc0-zkvm-elf\"\n\n[net]\ngit-fetch-with-cli = true\n";
        assert_eq!(
            set_cargo_build_jobs_toml(build_no_jobs, 4),
            "[build]\njobs = 4\ntarget = \"riscv32im-risc0-zkvm-elf\"\n\n[net]\ngit-fetch-with-cli = true\n"
        );

        let build_with_jobs = "# header\n[build] # section comment\njobs = 16 # all cores\nrustc-wrapper = \"sccache\"\n\n[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n";
        assert_eq!(
            set_cargo_build_jobs_toml(build_with_jobs, 4),
            "# header\n[build] # section comment\njobs = 4\nrustc-wrapper = \"sccache\"\n\n[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n"
        );

        let other_table_only = "[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n";
        assert_eq!(
            set_cargo_build_jobs_toml(other_table_only, 4),
            "[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n\n[build]\njobs = 4\n"
        );

        let top_level_dotted = "build.jobs = 8\n\n[net]\noffline = false\n";
        assert_eq!(
            set_cargo_build_jobs_toml(top_level_dotted, 4),
            "build.jobs = 4\n\n[net]\noffline = false\n"
        );
    }

    #[test]
    fn configure_docker_cargo_jobs_creates_and_respects_legacy_config() {
        let dir = tempdir().unwrap();
        configure_docker_cargo_jobs(dir.path(), 4).unwrap();
        let cfg_toml = dir.path().join(".cargo/config.toml");
        assert_eq!(
            std::fs::read_to_string(&cfg_toml).unwrap(),
            "[build]\njobs = 4\n"
        );

        let legacy_dir = tempdir().unwrap();
        let legacy_cargo = legacy_dir.path().join(".cargo");
        std::fs::create_dir_all(&legacy_cargo).unwrap();
        let legacy_cfg = legacy_cargo.join("config");
        std::fs::write(&legacy_cfg, "[build]\njobs = 12\n").unwrap();

        configure_docker_cargo_jobs(legacy_dir.path(), 3).unwrap();
        assert_eq!(
            std::fs::read_to_string(&legacy_cfg).unwrap(),
            "[build]\njobs = 3\n"
        );
        assert!(!legacy_cargo.join("config.toml").exists());
    }
}
