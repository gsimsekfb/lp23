//! CLI for the LEZ Program Registry (LP-0023).

pub mod commands;
pub mod output;
pub mod stats;

use std::path::PathBuf;

use async_trait::async_trait;
use clap::{
    parser::ValueSource, Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum,
};
use lez_registry_sdk::{LocalDir, LogosStorageRest, SdkError, StorageClient};
use thiserror::Error;

/// Standardized CLI exit codes.
pub mod exit_code {
    /// Command succeeded.
    pub const OK: i32 = 0;
    /// Operational, configuration, network, storage, wallet, validation, or build error.
    pub const ERROR: i32 = 1;
    /// Refused, rejected, not found, mismatch, or no-op outcome.
    pub const REFUSED: i32 = 2;
}

/// Error returned by CLI commands, mapped cleanly to exit codes.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    Refused(String),

    #[error("{0}")]
    NotFound(String),

    #[error("{0}")]
    NoOp(String),

    /// Verification completed and printed output, but rebuilt ImageID did not match chain header.
    #[error("verification mismatch")]
    VerifyMismatch,

    /// `get` completed and printed output, but no matching entry was found on chain.
    #[error("entry not found")]
    GetNotFound,

    /// An unauthorised transaction unexpectedly succeeded (or lacked a receipt to prove revert).
    #[error("{0}")]
    UnexpectedAcceptance(String),

    #[error("{0}")]
    Usage(String),

    #[error(transparent)]
    Sdk(#[from] SdkError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl CliError {
    /// Maps this error to one of [`exit_code::ERROR`] or [`exit_code::REFUSED`].
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Refused(_) | Self::NotFound(_) | Self::NoOp(_) => exit_code::REFUSED,
            Self::VerifyMismatch | Self::GetNotFound => exit_code::REFUSED,
            Self::Sdk(
                SdkError::TxRefused(_)
                | SdkError::TxReverted { .. }
                | SdkError::EntryNotFound(_)
                | SdkError::ProgramNotDeployed(_),
            ) => exit_code::REFUSED,
            Self::Usage(_)
            | Self::UnexpectedAcceptance(_)
            | Self::Sdk(_)
            | Self::Io(_)
            | Self::Json(_) => exit_code::ERROR,
        }
    }

    /// Returns `true` when the command already printed its structured output to stdout.
    #[must_use]
    pub fn already_printed(&self) -> bool {
        matches!(self, Self::VerifyMismatch | Self::GetNotFound)
    }

    /// Returns the machine-readable error status string for `--json` error envelopes.
    #[must_use]
    pub fn json_status(&self) -> &'static str {
        if self.exit_code() == exit_code::REFUSED {
            "refused"
        } else {
            "error"
        }
    }
}

/// Storage backend selected from CLI flags / environment variables.
#[derive(Debug, Clone)]
pub enum CliStorage {
    Rest(LogosStorageRest),
    Local(LocalDir),
}

impl CliStorage {
    /// Constructs a storage backend from explicit CLI flags / env vars.
    ///
    /// An explicit `--storage-url` CLI flag overrides `LEZ_STORAGE_DIR` from the environment;
    /// passing both `--storage-url` and `--storage-dir` on the command line is a usage error.
    pub fn from_cli(cli: &Cli) -> Result<Self, CliError> {
        if cli.storage_url_explicit && cli.storage_dir_explicit {
            return Err(CliError::Usage(
                "--storage-url and --storage-dir cannot both be passed on the command line".into(),
            ));
        }
        if cli.storage_url_explicit {
            Ok(Self::Rest(LogosStorageRest::new(&cli.storage_url)?))
        } else if let Some(ref dir) = cli.storage_dir {
            Ok(Self::Local(LocalDir::new(dir)?))
        } else {
            Ok(Self::Rest(LogosStorageRest::new(&cli.storage_url)?))
        }
    }

    /// Constructs a storage backend: `LocalDir` when `storage_dir` is set, otherwise REST.
    pub fn from_config(
        storage_url: &str,
        storage_dir: Option<&std::path::Path>,
    ) -> Result<Self, CliError> {
        if let Some(dir) = storage_dir {
            Ok(Self::Local(LocalDir::new(dir)?))
        } else {
            Ok(Self::Rest(LogosStorageRest::new(storage_url)?))
        }
    }
}

#[async_trait]
impl StorageClient for CliStorage {
    async fn upload(&self, data: &[u8]) -> lez_registry_sdk::Result<String> {
        match self {
            Self::Rest(s) => s.upload(data).await,
            Self::Local(s) => s.upload(data).await,
        }
    }

    async fn download(&self, cid: &str) -> lez_registry_sdk::Result<Vec<u8>> {
        match self {
            Self::Rest(s) => s.download(cid).await,
            Self::Local(s) => s.download(cid).await,
        }
    }

    async fn download_bounded(
        &self,
        cid: &str,
        max_bytes: usize,
    ) -> lez_registry_sdk::Result<Vec<u8>> {
        match self {
            Self::Rest(s) => s.download_bounded(cid, max_bytes).await,
            Self::Local(s) => s.download_bounded(cid, max_bytes).await,
        }
    }
}

/// CLI for the LEZ Program Registry (LP-0023).
#[derive(Debug, Parser)]
#[command(
    name = "lez-registry",
    version,
    about = "CLI for the LEZ Program Registry (LP-0023)",
    after_help = "Environment variables:\n  \
        LEZ_REGISTRY_PROGRAM_ID  Deployed registry program ID (base58)\n  \
        LEZ_SEQUENCER_URL        LEZ sequencer JSON-RPC URL (default: http://127.0.0.1:3040)\n  \
        LOGOS_STORAGE_URL        Logos Storage REST URL (default: http://127.0.0.1:8080)\n  \
        LEZ_STORAGE_DIR          Optional local directory storage backend (tests/offline)\n  \
        LEZ_VERIFIED_STORE       Optional override for verified.json path\n  \
        LEE_WALLET_HOME_DIR      LEZ wallet home directory (used by register/update)\n  \
        LEE_WALLET_PASSWORD      LEZ wallet password (used by register/update)"
)]
pub struct Cli {
    /// Deployed registry program ID (base58 AccountId).
    #[arg(long, global = true, env = "LEZ_REGISTRY_PROGRAM_ID")]
    pub registry: Option<String>,

    /// LEZ sequencer JSON-RPC endpoint.
    #[arg(
        long,
        global = true,
        env = "LEZ_SEQUENCER_URL",
        default_value = "http://127.0.0.1:3040"
    )]
    pub sequencer_url: String,

    /// Logos Storage REST API endpoint.
    #[arg(
        long,
        global = true,
        env = "LOGOS_STORAGE_URL",
        default_value = "http://127.0.0.1:8080"
    )]
    pub storage_url: String,

    /// Local directory storage backend (explicit --storage-url CLI flag overrides LEZ_STORAGE_DIR).
    #[arg(long, global = true, env = "LEZ_STORAGE_DIR")]
    pub storage_dir: Option<PathBuf>,

    /// True when `--storage-url` was explicitly supplied on the command line.
    #[arg(skip)]
    pub storage_url_explicit: bool,

    /// True when `--storage-dir` was explicitly supplied on the command line.
    #[arg(skip)]
    pub storage_dir_explicit: bool,

    /// Override path to the local verified.json store.
    #[arg(long, global = true, env = "LEZ_VERIFIED_STORE")]
    pub verified_store: Option<PathBuf>,

    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Register a deployed LEZ program (deployer entry if signer == program, else third-party).
    Register(RegisterArgs),

    /// Update an existing registry entry owned by the signing author.
    Update(UpdateArgs),

    /// Resolve a program ID to its loader header, metadata, local verification, and IDL.
    Get(GetArgs),

    /// List registered entries by scanning on-chain enumeration slots.
    List(ListArgs),

    /// Search registered entries client-side by text, author, or tag.
    Search(SearchArgs),

    /// Rebuild a program's source in Docker and compare ImageID against the on-chain header.
    Verify(VerifyArgs),

    /// Show locally verified program marks from verified.json (no network required).
    Verified,

    /// Compute registry counts and adoption metrics (optionally grouped by month and verification).
    Stats(StatsArgs),
}

#[derive(Debug, Args)]
pub struct RegisterArgs {
    /// Program ID (base58 AccountId or wallet label) to register.
    #[arg(long)]
    pub program: String,

    /// Human-readable program name (max 64 bytes).
    #[arg(long)]
    pub name: String,

    /// Program version string (max 32 bytes).
    #[arg(long)]
    pub version: String,

    /// Author display name (max 64 bytes).
    #[arg(long, default_value = "")]
    pub author_name: String,

    /// Short description (max 280 bytes).
    #[arg(long, default_value = "")]
    pub description: String,

    /// Tag(s), repeatable or comma-separated (max 5 tags, 24 bytes each).
    #[arg(long = "tag", value_delimiter = ',')]
    pub tags: Vec<String>,

    /// Path to a SPEL v2 IDL JSON file to validate and upload to storage.
    #[arg(long, conflicts_with = "idl_cid")]
    pub idl: Option<PathBuf>,

    /// Pre-uploaded IDL CID on storage.
    #[arg(long, conflicts_with = "idl")]
    pub idl_cid: Option<String>,

    /// Optional hex SHA-256 of the IDL (used with --idl-cid).
    #[arg(long, conflicts_with = "idl")]
    pub idl_sha256: Option<String>,

    /// Path to source git repository directory or pre-built .tar.gz archive to upload.
    #[arg(long, conflicts_with = "code_cid")]
    pub source: Option<PathBuf>,

    /// Pre-uploaded source tarball CID on storage.
    #[arg(long, conflicts_with = "source")]
    pub code_cid: Option<String>,

    /// Optional git repository URL (fallback for humans and verification).
    #[arg(long, default_value = "")]
    pub source_url: String,

    /// Git commit SHA (defaults to HEAD when --source is a git repo directory).
    #[arg(long)]
    pub commit: Option<String>,

    /// Pinned RISC0 Docker container tag (e.g. r0.1.91.1).
    #[arg(long, default_value = "")]
    pub build_tag: String,

    /// Workspace-relative Cargo.toml manifest path for the guest binary.
    #[arg(long, default_value = "")]
    pub manifest: String,

    /// Guest binary name (without .bin extension).
    #[arg(long, default_value = "")]
    pub bin: String,

    /// Optional hex claimed ImageID (defaults to on-chain program-loader header ImageID).
    #[arg(long)]
    pub claimed_image_id: Option<String>,

    /// Signing account (base58 AccountId or wallet label; defaults to --program).
    #[arg(long)]
    pub signer: Option<String>,

    /// Require deployer-entry mode targeting the canonical deployer PDA.
    /// If --signer does not control the program header key, submits an unsigned deployer tx
    /// so the sequencer refuses it (exit code 2).
    #[arg(long)]
    pub deployer: bool,

    /// Optional fee-paying account (base58 AccountId or wallet label).
    #[arg(long)]
    pub fee_payer: Option<String>,

    /// Optional starting enumeration slot hint.
    #[arg(long)]
    pub slot: Option<u64>,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Program ID (base58 AccountId or wallet label) to update.
    #[arg(long)]
    pub program: String,

    /// Signing account (base58 AccountId or wallet label; defaults to --program).
    #[arg(long)]
    pub signer: Option<String>,

    /// Require deployer-entry mode targeting the canonical deployer PDA.
    #[arg(long)]
    pub deployer: bool,

    /// Optional fee-paying account (base58 AccountId or wallet label).
    #[arg(long)]
    pub fee_payer: Option<String>,

    /// New program name.
    #[arg(long)]
    pub name: Option<String>,

    /// New program version.
    #[arg(long)]
    pub version: Option<String>,

    /// New author display name.
    #[arg(long)]
    pub author_name: Option<String>,

    /// New description.
    #[arg(long)]
    pub description: Option<String>,

    /// Replace tags (repeatable or comma-separated).
    #[arg(long = "tag", value_delimiter = ',', conflicts_with = "clear_tags")]
    pub tags: Option<Vec<String>>,

    /// Remove all tags.
    #[arg(long, conflicts_with = "tags")]
    pub clear_tags: bool,

    /// Path to a new SPEL v2 IDL JSON file to validate and upload to storage.
    #[arg(long, conflicts_with = "idl_cid")]
    pub idl: Option<PathBuf>,

    /// Pre-uploaded IDL CID on storage.
    #[arg(long, conflicts_with = "idl")]
    pub idl_cid: Option<String>,

    /// Optional hex SHA-256 of the IDL (used with --idl-cid).
    #[arg(long, conflicts_with = "idl")]
    pub idl_sha256: Option<String>,

    /// Path to a new source git repo directory or .tar.gz archive to upload.
    #[arg(long, conflicts_with = "code_cid")]
    pub source: Option<PathBuf>,

    /// Pre-uploaded source tarball CID on storage.
    #[arg(long, conflicts_with = "source")]
    pub code_cid: Option<String>,

    /// New git repository URL.
    #[arg(long)]
    pub source_url: Option<String>,

    /// New git commit SHA.
    #[arg(long)]
    pub commit: Option<String>,

    /// New pinned RISC0 Docker container tag.
    #[arg(long)]
    pub build_tag: Option<String>,

    /// New workspace-relative guest Cargo.toml manifest path.
    #[arg(long)]
    pub manifest: Option<String>,

    /// New guest binary name (without .bin extension).
    #[arg(long)]
    pub bin: Option<String>,

    /// New hex claimed ImageID.
    #[arg(long)]
    pub claimed_image_id: Option<String>,
}

impl UpdateArgs {
    /// Returns `true` if at least one metadata, pointer, or build field is specified.
    #[must_use]
    pub fn has_any_update(&self) -> bool {
        self.name.is_some()
            || self.version.is_some()
            || self.author_name.is_some()
            || self.description.is_some()
            || self.tags.is_some()
            || self.clear_tags
            || self.idl.is_some()
            || self.idl_cid.is_some()
            || self.idl_sha256.is_some()
            || self.source.is_some()
            || self.code_cid.is_some()
            || self.source_url.is_some()
            || self.commit.is_some()
            || self.build_tag.is_some()
            || self.manifest.is_some()
            || self.bin.is_some()
            || self.claimed_image_id.is_some()
    }
}

#[derive(Debug, Args)]
pub struct GetArgs {
    /// Program ID (base58 AccountId) to look up.
    pub program_id: String,

    /// Look up a specific author's entry for this program ID.
    #[arg(long)]
    pub author: Option<String>,

    /// Also list third-party entries alongside the deployer entry.
    #[arg(long)]
    pub include_third_party: bool,

    /// Print the raw IDL JSON payload in human-readable mode.
    #[arg(long)]
    pub show_idl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum EntryKindFilter {
    All,
    Deployer,
    ThirdParty,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Filter entries by kind.
    #[arg(long, value_enum, default_value_t = EntryKindFilter::All)]
    pub kind: EntryKindFilter,

    /// Maximum number of entries to display.
    #[arg(long)]
    pub limit: Option<usize>,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Case-insensitive substring query matching name, description, author, program ID, or tag.
    pub query: Option<String>,

    /// Filter by author name or base58 account ID.
    #[arg(long)]
    pub author: Option<String>,

    /// Filter by tag.
    #[arg(long)]
    pub tag: Option<String>,
}

#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Program ID (base58 AccountId) to verify.
    pub program_id: String,

    /// Verify a specific author's third-party entry instead of the deployer entry.
    #[arg(long)]
    pub author: Option<String>,

    /// Disable falling back to source_url + commit if code_cid is missing or unreachable.
    #[arg(long)]
    pub no_git_fallback: bool,

    /// Parallel cargo build jobs inside the Docker container.
    #[arg(long, default_value_t = 4)]
    pub jobs: u32,

    /// Do not write a matching verification mark to verified.json.
    #[arg(long)]
    pub no_save: bool,
}

#[derive(Debug, Args)]
pub struct StatsArgs {
    /// Group registration counts by UTC month (YYYY-MM).
    #[arg(long)]
    pub by_month: bool,

    /// Cross-check on-chain loader headers and local verified.json marks.
    #[arg(long)]
    pub verified: bool,
}

/// Executes a parsed [`Cli`] command.
pub async fn run(cli: Cli) -> Result<(), CliError> {
    commands::dispatch(cli).await
}

impl Cli {
    /// Parses CLI arguments while recording whether storage flags came from the command line.
    #[must_use]
    pub fn parse_cli() -> Self {
        let mut matches = Self::command().get_matches();
        let url_explicit = matches.value_source("storage_url") == Some(ValueSource::CommandLine);
        let dir_explicit = matches.value_source("storage_dir") == Some(ValueSource::CommandLine);
        let mut cli = Self::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.exit());
        cli.storage_url_explicit = url_explicit;
        cli.storage_dir_explicit = dir_explicit;
        cli
    }

    /// Parses CLI arguments from an iterator while recording explicit storage flags.
    pub fn try_parse_cli_from<I, T>(itr: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let mut matches = Self::command().try_get_matches_from(itr)?;
        let url_explicit = matches.value_source("storage_url") == Some(ValueSource::CommandLine);
        let dir_explicit = matches.value_source("storage_dir") == Some(ValueSource::CommandLine);
        let mut cli = Self::from_arg_matches_mut(&mut matches)?;
        cli.storage_url_explicit = url_explicit;
        cli.storage_dir_explicit = dir_explicit;
        Ok(cli)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use lez_registry_sdk::AccountId;

    #[test]
    fn parse_register_with_comma_and_repeated_tags() {
        let cli = Cli::try_parse_from([
            "lez-registry",
            "--registry",
            "11111111111111111111111111111111",
            "--json",
            "register",
            "--program",
            "prog1",
            "--name",
            "my-prog",
            "--version",
            "0.1.0",
            "--tag",
            "defi,token",
            "--tag",
            "infra",
            "--idl",
            "idl.json",
            "--source",
            ".",
            "--commit",
            "abcdef",
            "--build-tag",
            "r0.1.91.1",
            "--manifest",
            "guest/Cargo.toml",
            "--bin",
            "my_prog",
            "--signer",
            "acct2",
            "--deployer",
            "--fee-payer",
            "acct1",
        ])
        .unwrap();

        assert!(cli.json);
        match cli.command {
            Command::Register(args) => {
                assert_eq!(args.tags, vec!["defi", "token", "infra"]);
                assert!(args.deployer);
                assert_eq!(args.signer.as_deref(), Some("acct2"));
                assert_eq!(args.fee_payer.as_deref(), Some("acct1"));
            }
            other => panic!("expected Register, got {other:?}"),
        }
    }

    #[test]
    fn parse_register_rejects_conflicting_idl_and_source_flags() {
        assert!(Cli::try_parse_from([
            "lez-registry",
            "register",
            "--program",
            "p",
            "--name",
            "n",
            "--version",
            "0.1.0",
            "--idl",
            "a.json",
            "--idl-cid",
            "cid1",
        ])
        .is_err());

        assert!(Cli::try_parse_from([
            "lez-registry",
            "register",
            "--program",
            "p",
            "--name",
            "n",
            "--version",
            "0.1.0",
            "--source",
            ".",
            "--code-cid",
            "cid2",
        ])
        .is_err());
    }

    #[test]
    fn parse_update_get_list_search_verify_verified_stats() {
        let cli = Cli::try_parse_from(["lez-registry", "verified"]).unwrap();
        assert!(cli.registry.is_none());
        assert!(matches!(cli.command, Command::Verified));

        let cli = Cli::try_parse_from([
            "lez-registry",
            "update",
            "--program",
            "p",
            "--version",
            "0.2.0",
            "--clear-tags",
        ])
        .unwrap();
        match cli.command {
            Command::Update(u) => {
                assert!(u.has_any_update());
                assert!(u.clear_tags);
            }
            other => panic!("expected Update, got {other:?}"),
        }

        let cli = Cli::try_parse_from(["lez-registry", "update", "--program", "p"]).unwrap();
        match cli.command {
            Command::Update(u) => assert!(!u.has_any_update()),
            other => panic!("expected Update, got {other:?}"),
        }

        assert!(Cli::try_parse_from([
            "lez-registry",
            "update",
            "--program",
            "p",
            "--tag",
            "a",
            "--clear-tags",
        ])
        .is_err());

        let cli = Cli::try_parse_from([
            "lez-registry",
            "list",
            "--kind",
            "third-party",
            "--limit",
            "5",
        ])
        .unwrap();
        match cli.command {
            Command::List(l) => {
                assert_eq!(l.kind, EntryKindFilter::ThirdParty);
                assert_eq!(l.limit, Some(5));
            }
            other => panic!("expected List, got {other:?}"),
        }

        let cli = Cli::try_parse_from([
            "lez-registry",
            "search",
            "tok",
            "--author",
            "alice",
            "--tag",
            "defi",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::Search(_)));

        let cli = Cli::try_parse_from([
            "lez-registry",
            "verify",
            "p",
            "--no-git-fallback",
            "--jobs",
            "2",
            "--no-save",
        ])
        .unwrap();
        match cli.command {
            Command::Verify(v) => {
                assert!(v.no_git_fallback);
                assert_eq!(v.jobs, 2);
                assert!(v.no_save);
            }
            other => panic!("expected Verify, got {other:?}"),
        }

        let cli =
            Cli::try_parse_from(["lez-registry", "stats", "--by-month", "--verified"]).unwrap();
        match cli.command {
            Command::Stats(s) => {
                assert!(s.by_month);
                assert!(s.verified);
            }
            other => panic!("expected Stats, got {other:?}"),
        }
    }

    #[test]
    fn exit_code_mappings() {
        let id = AccountId::new([1; 32]);
        assert_eq!(
            CliError::Refused("no".into()).exit_code(),
            exit_code::REFUSED
        );
        assert_eq!(
            CliError::NotFound("no".into()).exit_code(),
            exit_code::REFUSED
        );
        assert_eq!(CliError::NoOp("no".into()).exit_code(), exit_code::REFUSED);
        assert_eq!(CliError::VerifyMismatch.exit_code(), exit_code::REFUSED);
        assert_eq!(CliError::GetNotFound.exit_code(), exit_code::REFUSED);
        assert_eq!(
            CliError::Sdk(SdkError::TxRefused("bad".into())).exit_code(),
            exit_code::REFUSED
        );
        assert_eq!(
            CliError::Sdk(SdkError::TxReverted {
                tx_hash: "0x1".into(),
                block_id: 2,
                reason: "rev".into(),
            })
            .exit_code(),
            exit_code::REFUSED
        );
        assert_eq!(
            CliError::Sdk(SdkError::EntryNotFound(id)).exit_code(),
            exit_code::REFUSED
        );
        assert_eq!(
            CliError::Sdk(SdkError::ProgramNotDeployed(id)).exit_code(),
            exit_code::REFUSED
        );

        assert_eq!(CliError::Usage("bad".into()).exit_code(), exit_code::ERROR);
        assert_eq!(
            CliError::UnexpectedAcceptance("security".into()).exit_code(),
            exit_code::ERROR
        );
        assert_eq!(
            CliError::Sdk(SdkError::Rpc("down".into())).exit_code(),
            exit_code::ERROR
        );
        assert_eq!(
            CliError::Sdk(SdkError::Storage("down".into())).exit_code(),
            exit_code::ERROR
        );
        assert_eq!(
            CliError::Sdk(SdkError::Validation("too long".into())).exit_code(),
            exit_code::ERROR
        );
        assert_eq!(
            CliError::Sdk(SdkError::Verify("docker failed".into())).exit_code(),
            exit_code::ERROR
        );
        assert_eq!(
            CliError::Sdk(SdkError::Wallet("missing".into())).exit_code(),
            exit_code::ERROR
        );
    }

    #[test]
    fn storage_flag_precedence_cli_url_overrides_env_dir() {
        // Explicit --storage-url wins over simulated LEZ_STORAGE_DIR (storage_dir_explicit=false)
        let mut cli = Cli::try_parse_cli_from([
            "lez-registry",
            "--storage-url",
            "http://127.0.0.1:9999",
            "verified",
        ])
        .unwrap();
        assert!(cli.storage_url_explicit);
        assert!(!cli.storage_dir_explicit);
        let tmp = tempfile::tempdir().unwrap();
        cli.storage_dir = Some(tmp.path().to_path_buf());
        let backend = CliStorage::from_cli(&cli).unwrap();
        assert!(matches!(backend, CliStorage::Rest(_)));

        // Non-explicit storage_url + storage_dir (from env) selects LocalDir
        let mut cli_env = Cli::try_parse_cli_from(["lez-registry", "verified"]).unwrap();
        assert!(!cli_env.storage_url_explicit);
        cli_env.storage_dir = Some(tmp.path().to_path_buf());
        assert!(matches!(
            CliStorage::from_cli(&cli_env).unwrap(),
            CliStorage::Local(_)
        ));

        // Explicit --storage-url AND --storage-dir on CLI -> usage error
        let cli_both = Cli::try_parse_cli_from([
            "lez-registry",
            "--storage-url",
            "http://127.0.0.1:9999",
            "--storage-dir",
            tmp.path().to_str().unwrap(),
            "verified",
        ])
        .unwrap();
        assert!(cli_both.storage_url_explicit && cli_both.storage_dir_explicit);
        assert!(matches!(
            CliStorage::from_cli(&cli_both),
            Err(CliError::Usage(_))
        ));
    }

    #[test]
    fn parse_rejects_idl_and_idl_sha256_together() {
        assert!(Cli::try_parse_cli_from([
            "lez-registry",
            "register",
            "--program",
            "p",
            "--name",
            "n",
            "--version",
            "0.1.0",
            "--idl",
            "idl.json",
            "--idl-sha256",
            "00",
        ])
        .is_err());

        assert!(Cli::try_parse_cli_from([
            "lez-registry",
            "update",
            "--program",
            "p",
            "--idl",
            "idl.json",
            "--idl-sha256",
            "00",
        ])
        .is_err());
    }
}
