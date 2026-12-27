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

/// Default maximum size for downloaded SPEL IDL artifacts (4 MiB).
pub const MAX_IDL_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum size for downloaded source archive tarballs (64 MiB).
pub const MAX_SOURCE_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;

/// Validates a content identifier (CID) strictly against path traversal and URL injection.
///
/// Permits only non-empty ASCII alphanumeric characters, `-`, and `_`.
pub fn validate_cid(cid: &str) -> Result<&str> {
    if cid.bytes().any(|b| b.is_ascii_control()) {
        return Err(SdkError::Storage(format!("invalid CID '{cid}'")));
    }
    let trimmed = cid.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(SdkError::Storage(format!("invalid CID '{cid}'")));
    }
    Ok(trimmed)
}

/// Off-chain content-addressed storage backend for IDL JSONs and source archives.
#[async_trait]
pub trait StorageClient: Send + Sync {
    /// Uploads raw bytes and returns the content identifier (CID).
    async fn upload(&self, data: &[u8]) -> Result<String>;

    /// Downloads raw bytes for `cid`.
    async fn download(&self, cid: &str) -> Result<Vec<u8>>;

    /// Downloads raw bytes for `cid`, rejecting payloads larger than `max_bytes`.
    async fn download_bounded(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let bytes = self.download(cid).await?;
        if bytes.len() > max_bytes {
            return Err(SdkError::Storage(format!(
                "artifact '{cid}' exceeds max size ({} > {max_bytes} bytes)",
                bytes.len()
            )));
        }
        Ok(bytes)
    }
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
    base_url_parsed: reqwest::Url,
    http: reqwest::Client,
}

impl LogosStorageRest {
    /// Creates a new client targeting `base_url` (e.g. `http://127.0.0.1:8080`).
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        let base_url = base_url.into().trim().trim_end_matches('/').to_owned();
        if base_url.is_empty() {
            return Err(SdkError::Storage("storage base URL cannot be empty".into()));
        }
        let parsed = reqwest::Url::parse(&base_url).map_err(|e| {
            SdkError::Storage(format!("invalid storage base URL '{base_url}': {e}"))
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
            return Err(SdkError::Storage(format!(
                "storage base URL '{base_url}' must be an http(s) URL with a host"
            )));
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| SdkError::Storage(format!("failed to build HTTP client: {e}")))?;
        Ok(Self {
            base_url,
            base_url_parsed: parsed,
            http,
        })
    }

    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn build_url(&self, segments: &[&str]) -> Result<reqwest::Url> {
        let mut url = self.base_url_parsed.clone();
        {
            let mut path = url.path_segments_mut().map_err(|()| {
                SdkError::Storage(format!(
                    "storage base URL '{}' cannot have path segments",
                    self.base_url
                ))
            })?;
            path.pop_if_empty();
            for seg in segments {
                path.push(seg);
            }
        }
        Ok(url)
    }
}

#[async_trait]
impl StorageClient for LogosStorageRest {
    async fn upload(&self, data: &[u8]) -> Result<String> {
        let url = self.build_url(&["api", "storage", "v1", "data"])?;
        let resp = self
            .http
            .post(url.clone())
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
        self.download_bounded(cid, MAX_SOURCE_ARCHIVE_BYTES).await
    }

    async fn download_bounded(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let safe_cid = validate_cid(cid)?;
        let url = self.build_url(&[
            "api", "storage", "v1", "data", safe_cid, "network", "stream",
        ])?;
        let mut resp = self
            .http
            .get(url.clone())
            .send()
            .await
            .map_err(|e| SdkError::Storage(format!("GET {url}: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            let mut preview_buf = Vec::new();
            const MAX_ERR_PREVIEW: usize = 4096;
            while preview_buf.len() < MAX_ERR_PREVIEW {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        let remaining = MAX_ERR_PREVIEW - preview_buf.len();
                        let take = chunk.len().min(remaining);
                        preview_buf.extend_from_slice(&chunk[..take]);
                        if chunk.len() >= remaining {
                            break;
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            let preview = String::from_utf8_lossy(&preview_buf);
            return Err(SdkError::Storage(format!(
                "GET {url} returned HTTP {status}: {}",
                preview.trim()
            )));
        }

        if let Some(len) = resp.content_length() {
            if len > max_bytes as u64 {
                return Err(SdkError::Storage(format!(
                    "GET {url} content-length {len} exceeds max size {max_bytes} bytes"
                )));
            }
        }

        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| SdkError::Storage(format!("reading bytes from {url}: {e}")))?
        {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(SdkError::Storage(format!(
                    "GET {url} response exceeded max size {max_bytes} bytes"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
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
        let safe = validate_cid(cid)?;
        let path = self.root.join(safe);
        tokio::fs::read(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SdkError::Storage(format!("CID '{safe}' not found in {}", self.root.display()))
            } else {
                SdkError::Io(e)
            }
        })
    }

    async fn download_bounded(&self, cid: &str, max_bytes: usize) -> Result<Vec<u8>> {
        let safe = validate_cid(cid)?;
        let path = self.root.join(safe);
        let meta = tokio::fs::metadata(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SdkError::Storage(format!("CID '{safe}' not found in {}", self.root.display()))
            } else {
                SdkError::Io(e)
            }
        })?;
        if meta.len() > max_bytes as u64 {
            return Err(SdkError::Storage(format!(
                "local artifact '{safe}' exceeds max size ({} > {max_bytes} bytes)",
                meta.len()
            )));
        }
        let bytes = tokio::fs::read(&path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SdkError::Storage(format!("CID '{safe}' not found in {}", self.root.display()))
            } else {
                SdkError::Io(e)
            }
        })?;
        if bytes.len() > max_bytes {
            return Err(SdkError::Storage(format!(
                "local artifact '{safe}' exceeds max size ({} > {max_bytes} bytes)",
                bytes.len()
            )));
        }
        Ok(bytes)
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
    repo_dir: impl AsRef<Path>,
    commit: &str,
) -> Result<PublishedArtifact> {
    let repo_dir = repo_dir.as_ref();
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
        .kill_on_drop(true)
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
        let artifact = publish_source(&store, repo.to_str().unwrap(), &sha)
            .await
            .unwrap();
        assert!(artifact.bytes_len > 0);
        let downloaded = store.download(&artifact.cid).await.unwrap();
        assert_eq!(sha256_bytes(&downloaded), artifact.sha256);

        // Reject flag-like commit strings
        assert!(publish_source(&store, &repo, "--output=/tmp/x")
            .await
            .is_err());
    }

    #[test]
    fn validate_cid_rejects_traversal_and_url_injection() {
        assert_eq!(
            validate_cid("z4etP5sampleCid_1-2").unwrap(),
            "z4etP5sampleCid_1-2"
        );
        assert_eq!(validate_cid("  local-abcd  ").unwrap(), "local-abcd");

        for bad in [
            "",
            "   ",
            "../escape",
            "../../debug/info#",
            "cid?x=1",
            "cid#frag",
            "a/b",
            "a\\b",
            "cid%2f",
            "a b",
            "foo.bar",
            "cid@host",
            "cid\n",
        ] {
            assert!(validate_cid(bad).is_err(), "expected invalid CID: {bad:?}");
        }
    }

    #[tokio::test]
    async fn local_dir_download_bounded_rejects_oversized() {
        let dir = tempdir().unwrap();
        let store = LocalDir::new(dir.path()).unwrap();
        let payload = vec![b'x'; 32];
        let cid = store.upload(&payload).await.unwrap();
        assert_eq!(store.download_bounded(&cid, 32).await.unwrap(), payload);
        assert!(matches!(
            store.download_bounded(&cid, 31).await,
            Err(SdkError::Storage(_))
        ));
    }

    #[tokio::test]
    async fn logos_storage_rest_download_bounded_enforces_limit_and_validates_cid() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut req_buf = [0u8; 1024];
                let n = stream.read(&mut req_buf).await.unwrap();
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let resp = if first_line.contains("/ok-cid/") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
                        .to_vec()
                } else if first_line.contains("/big-cid/") {
                    let body = vec![b'A'; 64];
                    let mut out = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    out.extend_from_slice(&body);
                    out
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
                        .to_vec()
                };
                let _ = stream.write_all(&resp).await;
            }
        });

        let client = LogosStorageRest::new(format!("http://{addr}")).unwrap();

        // Malicious CID rejected before any HTTP call
        assert!(matches!(
            client.download_bounded("../../debug/info#", 1024).await,
            Err(SdkError::Storage(_))
        ));
        assert!(LogosStorageRest::new("ftp://example.com").is_err());

        // Valid small download
        assert_eq!(
            client.download_bounded("ok-cid", 10).await.unwrap(),
            b"hello"
        );
        // Oversized download rejected
        assert!(matches!(
            client.download_bounded("big-cid", 16).await,
            Err(SdkError::Storage(_))
        ));
        // HTTP 404 handled cleanly
        assert!(matches!(
            client.download_bounded("missing-cid", 1024).await,
            Err(SdkError::Storage(_))
        ));

        server.await.unwrap();
    }
}
