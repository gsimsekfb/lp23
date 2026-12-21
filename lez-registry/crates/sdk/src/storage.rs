//! Logos Storage client trait, REST implementation, local directory test backend,
//! and IDL / source tarball publishing helpers.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use registry_core::Hash32;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spel_framework_core::idl::SpelIdl;
use tokio::process::Command;

use crate::error::{Result, SdkError};

/// Off-chain content-addressed storage backend for IDL JSONs and source archives.
#[async_trait]
pub trait StorageClient: Send + Sync {
    /// Uploads raw bytes and returns the content identifier (CID).
    async fn upload(&self, data: &[u8]) -> Result<String>;

    /// Downloads raw bytes for `cid`.
    async fn download(&self, cid: &str) -> Result<Vec<u8>>;
}

/// Metadata returned after publishing an artifact to storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedArtifact {
    pub cid: String,
    pub sha256: Hash32,
    pub bytes_len: usize,
}

/// HTTP REST client for a local or remote `logos-storage-nim` node.
///
/// Endpoints used:
/// - `POST /api/storage/v1/data` (upload raw bytes -> CID text)
/// - `GET  /api/storage/v1/data/{cid}/network/stream` (download raw bytes)
#[derive(Clone, Debug)]
pub struct LogosStorageRest {
    base_url: String,
    http: reqwest::Client,
}

impl LogosStorageRest {
    /// Creates a new client targeting `base_url` (e.g. `http://127.0.0.1:8080`).
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        let base_url = base_url.into().trim_end_matches('/').to_owned();
        if base_url.is_empty() {
            return Err(SdkError::Storage("storage base URL cannot be empty".into()));
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| SdkError::Storage(format!("failed to build HTTP client: {e}")))?;
        Ok(Self { base_url, http })
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

#[async_trait]
impl StorageClient for LogosStorageRest {
    async fn upload(&self, data: &[u8]) -> Result<String> {
        let url = format!("{}/api/storage/v1/data", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(data.to_vec())
            .send()
            .await
            .map_err(|e| SdkError::Storage(format!("POST {url}: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| SdkError::Storage(format!("reading response from {url}: {e}")))?;
        if !status.is_success() {
            return Err(SdkError::Storage(format!(
                "POST {url} returned HTTP {status}: {}",
                body.trim()
            )));
        }
        let cid = body.trim().to_owned();
        if cid.is_empty() {
            return Err(SdkError::Storage(format!(
                "POST {url} returned an empty CID"
            )));
        }
        Ok(cid)
    }

    async fn download(&self, cid: &str) -> Result<Vec<u8>> {
        let cid_trimmed = cid.trim();
        if cid_trimmed.is_empty() {
            return Err(SdkError::Storage("CID cannot be empty".into()));
        }
        let url = format!(
            "{}/api/storage/v1/data/{cid_trimmed}/network/stream",
            self.base_url
        );
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| SdkError::Storage(format!("GET {url}: {e}")))?;

        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| SdkError::Storage(format!("reading bytes from {url}: {e}")))?;
        if !status.is_success() {
            let preview = String::from_utf8_lossy(&bytes);
            return Err(SdkError::Storage(format!(
                "GET {url} returned HTTP {status}: {}",
                preview.trim()
            )));
        }
        Ok(bytes.to_vec())
    }
}

/// Content-addressed local directory storage backend (for offline tests & CI).
#[derive(Clone, Debug)]
pub struct LocalDir {
    root: PathBuf,
}

impl LocalDir {
    /// Opens or creates a local storage directory at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn validate_cid(cid: &str) -> Result<&str> {
        let trimmed = cid.trim();
        if trimmed.is_empty()
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains("..")
            || trimmed.contains('\0')
        {
            return Err(SdkError::Storage(format!("invalid local CID '{cid}'")));
        }
        Ok(trimmed)
    }
}

#[async_trait]
impl StorageClient for LocalDir {
    async fn upload(&self, data: &[u8]) -> Result<String> {
        let hash = sha256_bytes(data);
        let cid = format!("local-{}", hex::encode(hash));
        let path = self.root.join(&cid);
        tokio::fs::write(&path, data).await?;
        Ok(cid)
    }

    async fn download(&self, cid: &str) -> Result<Vec<u8>> {
        let safe = Self::validate_cid(cid)?;
        let path = self.root.join(safe);
        tokio::fs::read(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SdkError::Storage(format!("CID '{safe}' not found in {}", self.root.display()))
            } else {
                SdkError::Io(e)
            }
        })
    }
}

/// Computes SHA-256 of `data`.
#[must_use]
pub fn sha256_bytes(data: &[u8]) -> Hash32 {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

/// Validates a SPEL v2 IDL JSON payload and uploads it to storage.
pub async fn publish_idl<S: StorageClient + ?Sized>(
    storage: &S,
    idl_json: &[u8],
) -> Result<PublishedArtifact> {
    let text = std::str::from_utf8(idl_json)
        .map_err(|e| SdkError::InvalidIdl(format!("IDL is not valid UTF-8: {e}")))?;
    SpelIdl::from_json(text).map_err(SdkError::InvalidIdl)?;
    let sha256 = sha256_bytes(idl_json);
    let cid = storage.upload(idl_json).await?;
    Ok(PublishedArtifact {
        cid,
        sha256,
        bytes_len: idl_json.len(),
    })
}

/// Uploads pre-built source archive bytes (`.tar.gz`) to storage.
pub async fn publish_source_archive<S: StorageClient + ?Sized>(
    storage: &S,
    archive_bytes: &[u8],
) -> Result<PublishedArtifact> {
    if archive_bytes.is_empty() {
        return Err(SdkError::Storage("source archive cannot be empty".into()));
    }
    let sha256 = sha256_bytes(archive_bytes);
    let cid = storage.upload(archive_bytes).await?;
    Ok(PublishedArtifact {
        cid,
        sha256,
        bytes_len: archive_bytes.len(),
    })
}

/// Creates a deterministic gzipped tar archive via `git archive --format=tar.gz <commit>`
/// from `repo_dir` and uploads it to storage.
pub async fn publish_source<S: StorageClient + ?Sized>(
    storage: &S,
    repo_dir: &Path,
    commit: &str,
) -> Result<PublishedArtifact> {
    let commit = commit.trim();
    if commit.is_empty() || commit.starts_with('-') {
        return Err(SdkError::Validation(format!(
            "invalid git commit reference '{commit}'"
        )));
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .arg("archive")
        .arg("--format=tar.gz")
        .arg(commit)
        .output()
        .await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(SdkError::Storage(format!(
            "git archive failed for commit '{commit}' in {}: {}",
            repo_dir.display(),
            stderr.trim()
        )));
    }
    publish_source_archive(storage, &output.stdout).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    #[tokio::test]
    async fn local_dir_roundtrip_and_safety() {
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();

        let payload = b"hello logos storage";
        let cid = store.upload(payload).await.unwrap();
        assert!(cid.starts_with("local-"));
        assert_eq!(store.download(&cid).await.unwrap(), payload);

        assert!(store.download("missing-cid").await.is_err());
        assert!(store.download("../escape").await.is_err());
        assert!(store.download("a/b").await.is_err());
    }

    #[tokio::test]
    async fn publish_idl_validates_spel_v2_idl() {
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();

        let idl_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../idl/registry.json");
        let idl_bytes = std::fs::read(&idl_path).unwrap();
        let published = publish_idl(&store, &idl_bytes).await.unwrap();
        assert_eq!(published.bytes_len, idl_bytes.len());
        assert_eq!(published.sha256, sha256_bytes(&idl_bytes));
        assert_eq!(store.download(&published.cid).await.unwrap(), idl_bytes);

        // Reject invalid JSON and v1 IDL
        assert!(publish_idl(&store, b"not json").await.is_err());
        let v1 = br#"{"version":"0.1.0","name":"old","instructions":[]}"#;
        assert!(publish_idl(&store, v1).await.is_err());
    }

    #[tokio::test]
    async fn publish_source_archives_git_commit() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let run_git = |args: &[&str]| {
            let out = StdCommand::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            out
        };

        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);
        std::fs::write(repo.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
        run_git(&["add", "Cargo.toml"]);
        run_git(&["commit", "-m", "init"]);
        let sha = String::from_utf8(run_git(&["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_owned();

        let store = LocalDir::new(dir.path().join("store")).unwrap();
        let artifact = publish_source(&store, &repo, &sha).await.unwrap();
        assert!(artifact.bytes_len > 0);
        let downloaded = store.download(&artifact.cid).await.unwrap();
        assert_eq!(sha256_bytes(&downloaded), artifact.sha256);

        // Reject flag-like commit strings
        assert!(publish_source(&store, &repo, "--output=/tmp/x")
            .await
            .is_err());
    }
}
