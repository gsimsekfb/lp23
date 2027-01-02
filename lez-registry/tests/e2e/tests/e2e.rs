//! Self-contained end-to-end test suite against a fresh standalone LEZ sequencer
//! and Logos Storage (or LocalDir fallback when Docker is unavailable in `auto` mode).
//!
//! Run with:
//!   cargo build -p lez-registry-cli -j 4
//!   cargo test -p lez-registry-e2e -j 4 -- --ignored --nocapture

use std::{
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::Duration,
};

use chrono::{DateTime, Datelike};
use lez_registry_e2e::STANDALONE_GENESIS_JSON;
use lez_registry_sdk::{
    build_register_mentions, build_update_mentions, encode_register, encode_update,
    parse_account_id, publish_idl, publish_source, AccountId, BuildConfig, Fields, IdlStatus,
    IdlUnavailableReason, Kind, LezWallet, LocalDir, LogosStorageRest, ProgramHeaderInfo,
    RegistryClient, SearchQuery, SequencerHttpClient, SequencerRpc, StorageClient,
};
use serde_json::Value;
use tempfile::tempdir;
use wallet::account::{AccountIdWithPrivacy, Label};

const FUNDING_PK: &str = "2e03b2eff5a45478e7e79668d2a146cf2c5c7925bce927f2b1c67f2ab4fc0d26";
const ACCT1_SECRET: &str = "10a26a9aec7d34b82364eeae45c5294dbb0a764b000b94eeb9b58511dc487c4d";
const ACCT1_ID: &str = "7VDm7YRPvimbZgCzuFqCGf6RwPsTV3XY5W9DzT71oain";
const ACCT2_SECRET: &str = "717940b1cc55e5d6b2066dbf1d9a3f26f212f4db08d02388177fcfedd8a9be1b";
const ACCT2_ID: &str = "6AtC7ekAeMXh9QgiBoUnsb69SVEnCy9DMhCy4nmJDbkh";
const STORAGE_IMAGE: &str = "logosstorage/logos-storage-nim:latest";

struct ChildGuard {
    child: Option<Child>,
    docker_container: Option<String>,
}

impl ChildGuard {
    fn process(child: Child) -> Self {
        Self {
            child: Some(child),
            docker_container: None,
        }
    }

    fn container(name: String) -> Self {
        Self {
            child: None,
            docker_container: Some(name),
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(cname) = self.docker_container.take() {
            let _ = Command::new("docker")
                .args(["rm", "-f", &cname])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn resolve_cli_bin() -> PathBuf {
    if let Ok(p) = std::env::var("LEZ_REGISTRY_CLI_BIN") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "LEZ_REGISTRY_CLI_BIN does not exist: {}",
            path.display()
        );
        return path;
    }
    let candidate = workspace_root().join("target/debug/lez-registry");
    assert!(
        candidate.exists(),
        "missing CLI binary at {} (run `cargo build -p lez-registry-cli -j 4` first)",
        candidate.display()
    );
    candidate
}

fn resolve_guest_bin() -> PathBuf {
    if let Ok(p) = std::env::var("LEZ_REGISTRY_BIN") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "LEZ_REGISTRY_BIN does not exist: {}",
            path.display()
        );
        return path;
    }
    let candidate =
        workspace_root().join("target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin");
    assert!(
        candidate.exists(),
        "missing compiled guest binary at {} (run `./scripts/build-registry-program.sh` first)",
        candidate.display()
    );
    candidate
}

fn run_checked(cmd: &mut Command, label: &str) -> Output {
    let out = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn {label}: {e}"));
    assert!(
        out.status.success(),
        "{label} failed (exit={:?}):\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn run_cli(
    cli_bin: &Path,
    wallet_home: &Path,
    registry_id: &str,
    seq_url: &str,
    storage_args: &[&str],
    args: &[&str],
) -> Output {
    let mut cmd = Command::new(cli_bin);
    cmd.env_remove("LEZ_STORAGE_DIR")
        .env_remove("LOGOS_STORAGE_URL")
        .env("LEE_WALLET_HOME_DIR", wallet_home)
        .env("LEE_WALLET_PASSWORD", "")
        .args(["--registry", registry_id, "--sequencer-url", seq_url])
        .args(storage_args)
        .args(args);
    cmd.output().expect("spawn lez-registry CLI")
}

fn parse_stdout_json(out: &Output) -> Value {
    let s = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON stdout ({e}):\n{s}"))
}

fn copy_dir_excluding_target(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let name = entry.file_name();
        if name == "target" {
            continue;
        }
        let target = dst.join(name);
        if path.is_dir() {
            copy_dir_excluding_target(&path, &target);
        } else {
            std::fs::copy(&path, &target)
                .unwrap_or_else(|e| panic!("copy {}: {e}", path.display()));
        }
    }
}

fn prepare_source_snapshot(dest: &Path) -> String {
    let root = workspace_root();
    std::fs::create_dir_all(dest).unwrap();
    for root_file in ["Cargo.toml", "Cargo.lock"] {
        let src = root.join(root_file);
        let dst = dest.join(root_file);
        std::fs::copy(&src, &dst).unwrap_or_else(|e| panic!("copy {}: {e}", src.display()));
    }
    for sub in [
        "programs/registry/core",
        "programs/registry/program",
        "programs/registry/guest",
    ] {
        copy_dir_excluding_target(&root.join(sub), &dest.join(sub));
    }
    let git = |args: &[&str]| {
        run_checked(
            Command::new("git").arg("-C").arg(dest).args(args),
            &format!("git {}", args.join(" ")),
        );
    };
    git(&["init"]);
    git(&["config", "user.email", "e2e@example.com"]);
    git(&["config", "user.name", "E2E Test"]);
    git(&["add", "."]);
    git(&["commit", "-m", "snapshot"]);
    let head = run_checked(
        Command::new("git")
            .arg("-C")
            .arg(dest)
            .args(["rev-parse", "HEAD"]),
        "git rev-parse HEAD",
    );
    String::from_utf8(head.stdout).unwrap().trim().to_owned()
}

enum StorageBackend {
    Rest(String, Option<ChildGuard>),
    Local(PathBuf),
}

async fn resolve_storage(tmp_dir: &Path) -> StorageBackend {
    if let Ok(url) = std::env::var("LOGOS_STORAGE_URL") {
        println!("Using configured Logos Storage URL: {url}");
        return StorageBackend::Rest(url, None);
    }

    let mode = std::env::var("LEZ_E2E_STORAGE").unwrap_or_else(|_| "auto".into());
    if mode == "local" {
        let dir = tmp_dir.join("storage");
        std::fs::create_dir_all(&dir).unwrap();
        println!(
            "Using LocalDir storage backend (LEZ_E2E_STORAGE=local): {}",
            dir.display()
        );
        return StorageBackend::Local(dir);
    }

    let storage_image =
        std::env::var("LOGOS_STORAGE_IMAGE").unwrap_or_else(|_| STORAGE_IMAGE.to_owned());
    let port = pick_free_port();
    let cname = format!("lez-e2e-storage-{}-{port}", std::process::id());
    let started = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &cname,
            "-p",
            &format!("127.0.0.1:{port}:8080"),
            &storage_image,
            "storage",
            "--api-bindaddr=0.0.0.0",
            "--api-port=8080",
            "--nat=extip:127.0.0.1",
        ])
        .output();

    match started {
        Ok(out) if out.status.success() => {
            let guard = ChildGuard::container(cname);
            let url = format!("http://127.0.0.1:{port}");
            let http = reqwest::Client::new();
            let health_url = format!("{url}/api/storage/v1/data");
            let mut ready = false;
            for _ in 0..30 {
                if let Ok(resp) = http.get(&health_url).send().await {
                    if resp.status().is_success() {
                        ready = true;
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if ready {
                println!("Started ephemeral Logos Storage container at {url}");
                return StorageBackend::Rest(url, Some(guard));
            }
            drop(guard);
            if mode == "docker" {
                panic!("Logos Storage container failed health check at {health_url}");
            }
            eprintln!("Logos Storage health check timed out; falling back to LocalDir");
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if mode == "docker" {
                panic!("failed to start Logos Storage Docker container: {stderr}");
            }
            eprintln!("Docker storage unavailable ({stderr}); falling back to LocalDir");
        }
        Err(e) => {
            if mode == "docker" {
                panic!("docker unavailable for LEZ_E2E_STORAGE=docker: {e}");
            }
            eprintln!("docker unavailable ({e}); falling back to LocalDir");
        }
    }

    let dir = tmp_dir.join("storage");
    std::fs::create_dir_all(&dir).unwrap();
    StorageBackend::Local(dir)
}

async fn print_fee_receipt(rpc: &SequencerHttpClient, label: &str, tx_hash: common::HashType) {
    let receipt = rpc
        .get_transaction_receipt(tx_hash)
        .await
        .expect("get_transaction_receipt")
        .unwrap_or_else(|| panic!("missing receipt for {label} tx {tx_hash}"));
    assert!(receipt.success, "{label} tx {tx_hash} reverted");
    println!(
        "FEE_RECEIPT {label}: gas_exec={} gas_stor={} fee_base={} tip={} refund={}",
        receipt.fee.gas_exec,
        receipt.fee.gas_stor,
        receipt.fee.fee_base,
        receipt.fee.tip,
        receipt.fee.refund
    );
}

#[allow(clippy::too_many_arguments)]
async fn run_e2e_assertions<S: StorageClient>(
    client: &RegistryClient<SequencerHttpClient, S>,
    wallet: &LezWallet,
    cli_bin: &Path,
    wallet_home: &Path,
    registry_id: AccountId,
    registry_str: &str,
    seq_url: &str,
    storage_args: &[&str],
    header: &ProgramHeaderInfo,
    expected_image_id: &str,
    fee_payer: AccountId,
    third_party_author: AccountId,
    initial_fields: Fields,
) {
    // 6. Self-register the registry in itself as Deployer.
    let reg_receipt = client
        .register(
            wallet,
            registry_id,
            registry_id,
            Some(fee_payer),
            initial_fields.clone(),
        )
        .await
        .expect("register deployer entry");
    assert_eq!(reg_receipt.kind, Kind::Deployer);
    print_fee_receipt(client.rpc(), "REGISTER_DEPLOYER", reg_receipt.tx_hash).await;

    // 7. Resolve happy path.
    let resolved = client.resolve(registry_id).await.expect("resolve");
    assert_eq!(
        resolved.header.as_ref().map(|h| h.image_id_hex.as_str()),
        Some(expected_image_id)
    );
    let dep_entry = resolved
        .deployer_entry
        .expect("deployer entry should exist");
    assert_eq!(dep_entry.kind, Kind::Deployer);
    assert_eq!(dep_entry.fields.name, "lez-registry");
    assert!(matches!(
        resolved.idl,
        IdlStatus::Available { ref idl, .. } if idl.name == "registry"
    ));

    // 8. Graceful degradation when storage is unreachable (SDK + CLI).
    let offline_client = RegistryClient::new(
        registry_id,
        SequencerHttpClient::new(seq_url).unwrap(),
        LogosStorageRest::new("http://127.0.0.1:1").unwrap(),
    );
    let degraded = offline_client
        .resolve(registry_id)
        .await
        .expect("resolve must succeed when storage is down");
    assert_eq!(degraded.deployer_entry.as_ref(), Some(&dep_entry));
    assert!(matches!(
        degraded.idl,
        IdlStatus::Unavailable {
            reason: IdlUnavailableReason::FetchFailed(_)
        }
    ));

    let cli_degraded = run_cli(
        cli_bin,
        wallet_home,
        registry_str,
        seq_url,
        &["--storage-url", "http://127.0.0.1:1"],
        &["--json", "get", registry_str],
    );
    assert_eq!(cli_degraded.status.code(), Some(0));
    let cli_degraded_json = parse_stdout_json(&cli_degraded);
    assert_eq!(
        cli_degraded_json["deployer_entry"]["fields"]["name"],
        "lez-registry"
    );
    assert_eq!(cli_degraded_json["idl"]["status"], "unavailable");

    // 9. Unauthorised deployer registration attempt must be refused (SDK + CLI).
    let unauth_prog = AccountId::new([0x55; 32]);
    let next_slot = client.find_next_empty_slot().await.unwrap();
    let ts = client.current_timestamp_ms().await.unwrap();
    let unauth_mentions =
        build_register_mentions(registry_id, unauth_prog, unauth_prog, next_slot, false);
    let unauth_payload =
        encode_register(unauth_prog, next_slot, ts, initial_fields.clone()).unwrap();
    let unauth_err = wallet
        .send_pub_tx_paid_by(unauth_mentions, 0, unauth_payload, Some(fee_payer))
        .await
        .expect_err("SDK unauthorised deployer registration must be refused");
    assert!(
        matches!(unauth_err, wallet::ExecutionFailureKind::SimulatedRevert(_)),
        "expected SimulatedRevert for unauthorised deployer register, got: {unauth_err:#}"
    );

    // Duplicate deployer entry registration must be rejected in simulation.
    let dup_slot = client.find_next_empty_slot().await.unwrap();
    let dup_ts = client.current_timestamp_ms().await.unwrap();
    let dup_mentions =
        build_register_mentions(registry_id, registry_id, registry_id, dup_slot, true);
    let dup_payload =
        encode_register(registry_id, dup_slot, dup_ts, initial_fields.clone()).unwrap();
    let dup_err = wallet
        .send_pub_tx_paid_by(dup_mentions, 0, dup_payload, Some(fee_payer))
        .await
        .expect_err("duplicate deployer registration must be refused");
    assert!(
        matches!(dup_err, wallet::ExecutionFailureKind::SimulatedRevert(_)),
        "expected SimulatedRevert for duplicate deployer register, got: {dup_err:#}"
    );

    let cli_unauth = run_cli(
        cli_bin,
        wallet_home,
        registry_str,
        seq_url,
        storage_args,
        &[
            "--json",
            "register",
            "--program",
            registry_str,
            "--deployer",
            "--signer",
            "acct2",
            "--fee-payer",
            "acct1",
            "--name",
            "spoof",
            "--version",
            "9.9.9",
        ],
    );
    assert_eq!(cli_unauth.status.code(), Some(2));
    let unauth_stderr = String::from_utf8_lossy(&cli_unauth.stderr);
    assert!(
        unauth_stderr.contains("refused"),
        "expected refusal message in stderr: {unauth_stderr}"
    );

    // 10. Third-party registration intentionally colliding with deployer's slot (tests slot-race retry).
    let mut tp_fields = initial_fields.clone();
    tp_fields.name = "registry-mirror".into();
    tp_fields.author_name = "Community Reviewer".into();
    tp_fields.tags = vec!["community".into()];
    let tp_receipt = client
        .register_at_slot(
            wallet,
            registry_id,
            third_party_author,
            Some(fee_payer),
            reg_receipt.slot,
            tp_fields,
        )
        .await
        .expect("register third-party entry with slot-race retry");
    assert_eq!(tp_receipt.kind, Kind::ThirdParty);
    assert!(
        tp_receipt.retried_slot_race,
        "expected slot-race retry when colliding with occupied slot"
    );
    assert!(tp_receipt.slot > reg_receipt.slot);
    print_fee_receipt(client.rpc(), "REGISTER_THIRD_PARTY", tp_receipt.tx_hash).await;

    // 11. Author-only update: non-author / unauthorized deployer update refused (SDK + CLI), then deployer updates.
    let ts_bad = client.current_timestamp_ms().await.unwrap();
    let mut non_author_fields = initial_fields.clone();
    non_author_fields.version = "9.9.9".into();
    // Try updating a nonexistent entry under a different program ID via third_party_author -> refused.
    let bad_prog = AccountId::new([0x66; 32]);
    let bad_upd_payload = encode_update(bad_prog, ts_bad, non_author_fields.clone()).unwrap();
    let missing_upd_err = wallet
        .send_pub_tx_paid_by(
            build_update_mentions(registry_id, bad_prog, third_party_author),
            0,
            bad_upd_payload,
            Some(fee_payer),
        )
        .await
        .expect_err("nonexistent entry update must be refused");
    assert!(
        matches!(
            missing_upd_err,
            wallet::ExecutionFailureKind::SimulatedRevert(_)
        ),
        "expected SimulatedRevert for nonexistent entry update, got: {missing_upd_err:#}"
    );
    // Also test unsigned deployer update targeting registry_id's deployer PDA.
    let mut unsigned_dep_mentions = build_update_mentions(registry_id, registry_id, registry_id);
    unsigned_dep_mentions[0].identity = wallet::AccountIdentity::PublicNoSign(registry_id);
    unsigned_dep_mentions[0].authorizes = false;
    let unsigned_dep_payload = encode_update(registry_id, ts_bad, non_author_fields).unwrap();
    let unauth_upd_err = wallet
        .send_pub_tx_paid_by(
            unsigned_dep_mentions,
            0,
            unsigned_dep_payload,
            Some(fee_payer),
        )
        .await
        .expect_err("unauthorised deployer update must be refused");
    assert!(
        matches!(
            unauth_upd_err,
            wallet::ExecutionFailureKind::SimulatedRevert(_)
        ),
        "expected SimulatedRevert for unauthorised deployer update, got: {unauth_upd_err:#}"
    );

    let cli_unauth_upd = run_cli(
        cli_bin,
        wallet_home,
        registry_str,
        seq_url,
        storage_args,
        &[
            "--json",
            "update",
            "--program",
            registry_str,
            "--deployer",
            "--signer",
            "acct2",
            "--fee-payer",
            "acct1",
            "--version",
            "9.9.9",
        ],
    );
    assert_eq!(cli_unauth_upd.status.code(), Some(2));
    let unauth_upd_stderr = String::from_utf8_lossy(&cli_unauth_upd.stderr);
    assert!(
        unauth_upd_stderr.contains("refused"),
        "expected refusal message in stderr: {unauth_upd_stderr}"
    );

    let mut updated_fields = initial_fields.clone();
    updated_fields.version = "0.1.1".into();
    updated_fields.description = "Canonical LEZ Program Registry (updated)".into();
    let upd_receipt = client
        .update(
            wallet,
            registry_id,
            registry_id,
            Some(fee_payer),
            updated_fields,
        )
        .await
        .expect("deployer update");
    print_fee_receipt(client.rpc(), "UPDATE_DEPLOYER", upd_receipt.tx_hash).await;

    let after_upd = client
        .get_deployer_entry(registry_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_upd.fields.version, "0.1.1");
    assert_eq!(after_upd.fields.idl_cid, initial_fields.idl_cid);
    assert_eq!(after_upd.fields.code_cid, initial_fields.code_cid);
    assert_eq!(after_upd.registered_at_ms, dep_entry.registered_at_ms);
    assert!(after_upd.updated_at_ms >= after_upd.registered_at_ms);
    assert_eq!(after_upd.slot, dep_entry.slot);
    assert_eq!(after_upd.fields.claimed_image_id, header.image_id);

    // 12. Discovery: list, search, third_party_entries, and CLI stats --by-month.
    let all = client.list().await.expect("list");
    assert!(all.len() >= 2);

    let found_name = client
        .search(&SearchQuery::text("lez-registry"))
        .await
        .unwrap();
    assert!(found_name.iter().any(|e| e.kind == Kind::Deployer));

    let found_author = client
        .search(&SearchQuery::default().with_author("Community Reviewer"))
        .await
        .unwrap();
    assert!(found_author.iter().any(|e| e.kind == Kind::ThirdParty));

    let found_tag = client
        .search(&SearchQuery::default().with_tag("INFRA"))
        .await
        .unwrap();
    assert!(found_tag.iter().any(|e| e.kind == Kind::Deployer));

    let tps = client.third_party_entries(registry_id).await.unwrap();
    assert!(tps.iter().any(|e| e.author == third_party_author));

    let cli_stats = run_cli(
        cli_bin,
        wallet_home,
        registry_str,
        seq_url,
        storage_args,
        &["--json", "stats", "--by-month"],
    );
    assert_eq!(cli_stats.status.code(), Some(0));
    let stats_json = parse_stdout_json(&cli_stats);
    assert!(stats_json["total_entries"].as_u64().unwrap() >= 2);
    let dt = DateTime::from_timestamp_millis(dep_entry.registered_at_ms as i64).unwrap();
    let expected_month = format!("{:04}-{:02}", dt.year(), dt.month());
    let months = stats_json["by_month"].as_array().unwrap();
    assert!(
        months.iter().any(|m| m["month"] == expected_month),
        "expected month {expected_month} in {months:?}"
    );
}

#[tokio::test]
#[ignore = "requires sequencer_service, wallet, spel, and compiled registry.bin"]
async fn e2e_full_lifecycle() {
    let root = workspace_root();
    let cli_bin = resolve_cli_bin();
    let guest_bin = resolve_guest_bin();
    let expected_image_id = std::fs::read_to_string(root.join("idl/registry.image-id"))
        .expect("read idl/registry.image-id")
        .trim()
        .to_owned();

    // Confirm guest binary ImageID matches idl/registry.image-id before booting localnet.
    let pid_out = run_checked(
        Command::new("spel").args(["program-id", guest_bin.to_str().unwrap(), "--format", "hex"]),
        "spel program-id",
    );
    let actual_image_id = String::from_utf8(pid_out.stdout).unwrap().trim().to_owned();
    assert_eq!(
        actual_image_id, expected_image_id,
        "registry.bin ImageID does not match idl/registry.image-id"
    );

    let tmp = tempdir().expect("tempdir");
    let seq_home = tmp.path().join("sequencer_home");
    let wallet_home = tmp.path().join("wallet_home");
    let seq_cfg = tmp.path().join("sequencer_config.json");
    let seq_log = tmp.path().join("sequencer.log");
    std::fs::write(&seq_cfg, STANDALONE_GENESIS_JSON).unwrap();
    std::fs::create_dir_all(&wallet_home).unwrap();

    let rpc_port = pick_free_port();
    let metrics_port = pick_free_port();
    let seq_url = format!("http://127.0.0.1:{rpc_port}");

    // 1. Setup and start standalone sequencer_service.
    run_checked(
        Command::new("sequencer_service").args([
            "setup",
            seq_home.to_str().unwrap(),
            "--config",
            seq_cfg.to_str().unwrap(),
            "--funding-public-key",
            FUNDING_PK,
            "--create-channel",
        ]),
        "sequencer_service setup",
    );
    let log_file = std::fs::File::create(&seq_log).unwrap();
    let log_err = log_file.try_clone().unwrap();
    let seq_child = Command::new("sequencer_service")
        .args([
            "start",
            seq_home.to_str().unwrap(),
            "--rpc-listen-address",
            &format!("127.0.0.1:{rpc_port}"),
            "--metrics-listen-address",
            &format!("127.0.0.1:{metrics_port}"),
        ])
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .spawn()
        .expect("spawn sequencer_service");
    let _seq_guard = ChildGuard::process(seq_child);

    let rpc = SequencerHttpClient::new(&seq_url).expect("rpc client");
    let mut seq_ready = false;
    for _ in 0..30 {
        if rpc.check_health().await.is_ok() {
            seq_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    if !seq_ready {
        let logs = std::fs::read_to_string(&seq_log).unwrap_or_default();
        panic!("sequencer_service did not become ready at {seq_url}:\n{logs}");
    }

    // 2. Initialize fresh wallet and import funded genesis accounts.
    let wallet_cfg = serde_json::json!({
        "sequencer": { "sequencer_addr": seq_url },
        "seq_poll_timeout": "30s",
        "seq_tx_poll_max_blocks": 15,
        "seq_poll_max_retries": 10,
        "seq_block_poll_max_amount": 100
    });
    std::fs::write(
        wallet_home.join("wallet_config.json"),
        serde_json::to_string_pretty(&wallet_cfg).unwrap(),
    )
    .unwrap();

    for (secret, id, label) in [
        (ACCT1_SECRET, ACCT1_ID, "acct1"),
        (ACCT2_SECRET, ACCT2_ID, "acct2"),
    ] {
        run_checked(
            Command::new("wallet")
                .env("LEE_WALLET_HOME_DIR", &wallet_home)
                .env("LEE_WALLET_PASSWORD", "")
                .args(["account", "import", "public", "--secret", secret]),
            "wallet account import",
        );
        run_checked(
            Command::new("wallet")
                .env("LEE_WALLET_HOME_DIR", &wallet_home)
                .env("LEE_WALLET_PASSWORD", "")
                .args([
                    "account",
                    "label",
                    "--account-id",
                    &format!("Public/{id}"),
                    "--label",
                    label,
                ]),
            "wallet account label",
        );
    }

    // 3. Deploy registry program and verify on-chain header.
    let deploy_out = run_checked(
        Command::new("spel")
            .env("LEE_WALLET_HOME_DIR", &wallet_home)
            .env("LEE_WALLET_PASSWORD", "")
            .args([
                "deploy",
                guest_bin.to_str().unwrap(),
                "--fee-payer",
                ACCT1_ID,
                "--no-save",
            ]),
        "spel deploy",
    );
    let registry_str = String::from_utf8(deploy_out.stdout)
        .unwrap()
        .lines()
        .last()
        .unwrap_or("")
        .trim()
        .to_owned();
    let registry_id = parse_account_id(&registry_str).expect("deployed registry id");
    println!("Deployed registry program ID: {registry_id}");

    run_checked(
        Command::new("spel")
            .env("LEE_WALLET_HOME_DIR", &wallet_home)
            .env("LEE_WALLET_PASSWORD", "")
            .args([
                "program-info",
                &registry_str,
                "--verify",
                guest_bin.to_str().unwrap(),
            ]),
        "spel program-info --verify",
    );

    // 4. Open wallet backed by this sequencer URL without mutating process env.
    let wallet = wallet::WalletCore::new_update_chain_with_client(
        wallet_home.join("wallet_config.json"),
        wallet_home.join("storage.json"),
        None,
        "",
        rpc.inner().clone(),
    )
    .expect("open wallet with rpc client");
    let fee_payer = parse_account_id(ACCT1_ID).unwrap();
    let third_party_author = match wallet
        .storage()
        .resolve_label(&Label::new("acct2"))
        .unwrap()
    {
        AccountIdWithPrivacy::Public(id) | AccountIdWithPrivacy::Private(id) => id,
    };

    let header = lez_registry_sdk::read_program_header(&rpc, registry_id)
        .await
        .expect("read header")
        .expect("registry must be deployed");
    assert_eq!(header.image_id_hex, expected_image_id);

    let idl_bytes = std::fs::read(root.join("idl/registry.json")).expect("read idl/registry.json");
    let src_repo = tmp.path().join("src-repo");
    let commit = prepare_source_snapshot(&src_repo);

    // 5. Start storage backend and run all E2E assertions.
    let storage_backend = resolve_storage(tmp.path()).await;
    match storage_backend {
        StorageBackend::Rest(url, _guard) => {
            let storage = LogosStorageRest::new(&url).unwrap();
            let idl_art = publish_idl(&storage, &idl_bytes)
                .await
                .expect("publish IDL");
            let code_art = publish_source(&storage, &src_repo, &commit)
                .await
                .expect("publish source");
            let initial_fields = Fields {
                name: "lez-registry".into(),
                version: "0.1.0".into(),
                author_name: "Logos Core".into(),
                description: "Canonical LEZ Program Registry".into(),
                tags: vec!["registry".into(), "infra".into()],
                idl_cid: idl_art.cid,
                idl_sha256: idl_art.sha256,
                code_cid: code_art.cid,
                source_url: "https://github.com/logos-co/lez-registry".into(),
                commit,
                build: BuildConfig {
                    docker_tag: "r0.1.91.1".into(),
                    manifest_path: "programs/registry/guest/Cargo.toml".into(),
                    bin_name: "registry".into(),
                },
                claimed_image_id: header.image_id,
            };
            let client = RegistryClient::new(registry_id, rpc, storage);
            let storage_args = ["--storage-url", url.as_str()];
            run_e2e_assertions(
                &client,
                &wallet,
                &cli_bin,
                &wallet_home,
                registry_id,
                &registry_str,
                &seq_url,
                &storage_args,
                &header,
                &expected_image_id,
                fee_payer,
                third_party_author,
                initial_fields,
            )
            .await;
        }
        StorageBackend::Local(dir) => {
            let dir_str = dir.to_str().unwrap().to_owned();
            let storage = LocalDir::new(&dir).unwrap();
            let idl_art = publish_idl(&storage, &idl_bytes)
                .await
                .expect("publish IDL");
            let code_art = publish_source(&storage, &src_repo, &commit)
                .await
                .expect("publish source");
            let initial_fields = Fields {
                name: "lez-registry".into(),
                version: "0.1.0".into(),
                author_name: "Logos Core".into(),
                description: "Canonical LEZ Program Registry".into(),
                tags: vec!["registry".into(), "infra".into()],
                idl_cid: idl_art.cid,
                idl_sha256: idl_art.sha256,
                code_cid: code_art.cid,
                source_url: "https://github.com/logos-co/lez-registry".into(),
                commit,
                build: BuildConfig {
                    docker_tag: "r0.1.91.1".into(),
                    manifest_path: "programs/registry/guest/Cargo.toml".into(),
                    bin_name: "registry".into(),
                },
                claimed_image_id: header.image_id,
            };
            let client = RegistryClient::new(registry_id, rpc, storage);
            let storage_args = ["--storage-dir", dir_str.as_str()];
            run_e2e_assertions(
                &client,
                &wallet,
                &cli_bin,
                &wallet_home,
                registry_id,
                &registry_str,
                &seq_url,
                &storage_args,
                &header,
                &expected_image_id,
                fee_payer,
                third_party_author,
                initial_fields,
            )
            .await;
        }
    }
}
