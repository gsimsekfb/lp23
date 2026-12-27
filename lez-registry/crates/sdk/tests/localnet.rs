//! Integration tests against a live standalone LEZ sequencer (and optionally Logos Storage).
//!
//! Run with:
//!   LEE_WALLET_HOME_DIR=~/lp23-deps/localnet/wallet_home \
//!   LEE_WALLET_PASSWORD="" \
//!   LEZ_SEQUENCER_URL=http://127.0.0.1:3040 \
//!   LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id> \
//!   LOGOS_STORAGE_URL=http://127.0.0.1:18088 \
//!   cargo test -p lez-registry-sdk --test localnet -j 4 -- --ignored --nocapture

use std::{path::Path, process::Command};

use lez_registry_sdk::{
    build_register_mentions, open_wallet_from_env, parse_account_id, publish_idl, publish_source,
    sha256_bytes, AccountId, BuildConfig, Fields, IdlStatus, IdlUnavailableReason, Kind, LezWallet,
    LocalDir, LogosStorageRest, RegistryClient, SdkError, SearchQuery, SequencerHttpClient,
    SequencerRpc, StorageClient, VerifyOptions,
};
use tempfile::tempdir;
use wallet::account::{AccountIdWithPrivacy, Label};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}

fn required_account(key: &str) -> AccountId {
    let raw = std::env::var(key).unwrap_or_else(|_| panic!("set {key} to run localnet tests"));
    parse_account_id(&raw).unwrap_or_else(|e| panic!("invalid {key}: {e}"))
}

fn resolve_label_or_id(wallet: &LezWallet, name: &str) -> Option<AccountId> {
    if let Ok(id) = parse_account_id(name) {
        return Some(id);
    }
    match wallet.storage().resolve_label(&Label::new(name))? {
        AccountIdWithPrivacy::Public(id) | AccountIdWithPrivacy::Private(id) => Some(id),
    }
}

async fn pick_fee_payer(wallet: &LezWallet) -> AccountId {
    if let Ok(raw) = std::env::var("LEZ_FEE_PAYER") {
        if let Some(id) = resolve_label_or_id(wallet, &raw) {
            return id;
        }
    }
    if let Some(id) = resolve_label_or_id(wallet, "acct1") {
        return id;
    }
    for (id, _) in wallet.storage().key_chain().public_account_ids() {
        if wallet.get_account_balance(id).await.unwrap_or(0) > 0 {
            return id;
        }
    }
    panic!("no funded public fee payer found in wallet");
}

fn pick_third_party_author(wallet: &LezWallet, exclude: AccountId) -> AccountId {
    if let Ok(raw) = std::env::var("LEZ_THIRD_PARTY_AUTHOR") {
        if let Some(id) = resolve_label_or_id(wallet, &raw) {
            assert_ne!(id, exclude);
            return id;
        }
    }
    if let Some(id) = resolve_label_or_id(wallet, "acct2") {
        if id != exclude {
            return id;
        }
    }
    for (id, _) in wallet.storage().key_chain().public_account_ids() {
        if id != exclude {
            return id;
        }
    }
    panic!("no second public account found in wallet for third-party test");
}

async fn run_lifecycle_with_storage<S: StorageClient>(
    client: &RegistryClient<SequencerHttpClient, S>,
    wallet: &LezWallet,
    registry_id: AccountId,
    sequencer_url: &str,
) {
    let fee_payer = pick_fee_payer(wallet).await;
    let third_party_author = pick_third_party_author(wallet, registry_id);

    // 1. Publish registry IDL
    let idl_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../idl/registry.json");
    let idl_bytes = std::fs::read(&idl_path).expect("read idl/registry.json");
    let idl_art = publish_idl(client.storage(), &idl_bytes)
        .await
        .expect("publish IDL");

    let header = client
        .get_header(registry_id)
        .await
        .expect("read registry header")
        .expect("registry program must be deployed");

    let initial_fields = Fields {
        name: "lez-registry".into(),
        version: "0.1.0".into(),
        author_name: "Logos Core".into(),
        description: "Canonical LEZ Program Registry".into(),
        tags: vec!["registry".into(), "infra".into()],
        idl_cid: idl_art.cid.clone(),
        idl_sha256: idl_art.sha256,
        code_cid: String::new(),
        source_url: "https://github.com/logos-co/lez-registry".into(),
        commit: "stage2-test".into(),
        build: BuildConfig {
            docker_tag: "r0.1.91.1".into(),
            manifest_path: "programs/registry/guest/Cargo.toml".into(),
            bin_name: "registry".into(),
        },
        claimed_image_id: header.image_id,
    };

    // 2. Register deployer entry (signer == registry_id)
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
    assert!(!reg_receipt.retried_slot_race);
    println!(
        "Registered deployer entry at {} (slot {}, tx {})",
        reg_receipt.entry_address, reg_receipt.slot, reg_receipt.tx_hash
    );

    // 3. Resolve happy path
    let resolved = client.resolve(registry_id).await.expect("resolve");
    assert_eq!(resolved.header.as_ref(), Some(&header));
    let dep_entry = resolved
        .deployer_entry
        .expect("deployer entry should exist");
    assert_eq!(dep_entry.kind, Kind::Deployer);
    assert_eq!(dep_entry.fields.name, "lez-registry");
    assert!(matches!(
        resolved.idl,
        IdlStatus::Available { ref idl, .. } if idl.name == "registry"
    ));

    // 4. Graceful degradation when storage node is unreachable
    let offline_storage = LogosStorageRest::new("http://127.0.0.1:1").unwrap();
    let offline_client = RegistryClient::new(
        registry_id,
        SequencerHttpClient::new(sequencer_url).unwrap(),
        offline_storage,
    );
    let degraded = offline_client
        .resolve(registry_id)
        .await
        .expect("resolve must not fail when storage is down");
    assert_eq!(degraded.deployer_entry.as_ref(), Some(&dep_entry));
    assert!(matches!(
        degraded.idl,
        IdlStatus::Unavailable {
            reason: IdlUnavailableReason::FetchFailed(_)
        }
    ));

    // 5. Unauthorised deployer attempt must be refused in simulation
    let unauth_prog = AccountId::new([0x55; 32]);
    let next_slot = client.find_next_empty_slot().await.unwrap();
    let ts = client.current_timestamp_ms().await.unwrap();
    let unauth_mentions =
        build_register_mentions(registry_id, unauth_prog, unauth_prog, next_slot, false);
    let unauth_payload =
        lez_registry_sdk::encode_register(unauth_prog, next_slot, ts, initial_fields.clone())
            .unwrap();
    let unauth_err = wallet
        .send_pub_tx_paid_by(unauth_mentions, 0, unauth_payload, Some(fee_payer))
        .await
        .expect_err("unauthorised deployer call must be refused");
    assert!(
        matches!(unauth_err, wallet::ExecutionFailureKind::SimulatedRevert(_)),
        "expected SimulatedRevert for unauthorised deployer call, got: {unauth_err:#}"
    );
    println!("Unauthorised deployer attempt refused as expected: {unauth_err:#}");

    // 6. Third-party registration targeting occupied slot 0 -> tests slot-race retry once!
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
            reg_receipt.slot, // intentionally collide with occupied slot!
            tp_fields,
        )
        .await
        .expect("third-party register with slot race retry should succeed");
    assert_eq!(tp_receipt.kind, Kind::ThirdParty);
    assert!(
        tp_receipt.retried_slot_race,
        "expected slot race retry flag to be set"
    );
    assert!(tp_receipt.slot > reg_receipt.slot);
    println!(
        "Registered third-party entry at {} after slot-race retry (slot {})",
        tp_receipt.entry_address, tp_receipt.slot
    );

    // 7. Update deployer entry
    let mut updated_fields = initial_fields;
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
    assert_eq!(upd_receipt.entry_address, reg_receipt.entry_address);

    let after_upd = client
        .get_deployer_entry(registry_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_upd.fields.version, "0.1.1");
    assert_eq!(after_upd.registered_at_ms, dep_entry.registered_at_ms);
    assert!(after_upd.updated_at_ms >= after_upd.registered_at_ms);
    assert_eq!(after_upd.slot, dep_entry.slot);

    // 8. List, search, third_party_entries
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
}

#[tokio::test]
#[ignore = "requires running standalone localnet sequencer and deployed registry"]
async fn localnet_full_lifecycle() {
    let sequencer_url = env_or("LEZ_SEQUENCER_URL", "http://127.0.0.1:3040");
    let registry_id = required_account("LEZ_REGISTRY_PROGRAM_ID");
    let wallet = open_wallet_from_env().expect("open wallet from env");
    let rpc = SequencerHttpClient::new(&sequencer_url).expect("connect sequencer");
    rpc.check_health().await.expect("sequencer health check");

    if let Ok(storage_url) = std::env::var("LOGOS_STORAGE_URL") {
        let storage = LogosStorageRest::new(storage_url).expect("storage client");
        let client = RegistryClient::new(registry_id, rpc, storage);
        run_lifecycle_with_storage(&client, &wallet, registry_id, &sequencer_url).await;
    } else {
        let tmp = tempdir().unwrap();
        let storage = LocalDir::new(tmp.path()).unwrap();
        let client = RegistryClient::new(registry_id, rpc, storage);
        run_lifecycle_with_storage(&client, &wallet, registry_id, &sequencer_url).await;
    }
}

#[tokio::test]
#[ignore = "requires running standalone localnet sequencer, Docker, and deployed registry"]
async fn localnet_verify_docker_rebuild() {
    let sequencer_url = env_or("LEZ_SEQUENCER_URL", "http://127.0.0.1:3040");
    let registry_id = required_account("LEZ_REGISTRY_PROGRAM_ID");
    let rpc = SequencerHttpClient::new(&sequencer_url).expect("connect sequencer");
    rpc.check_health().await.expect("sequencer health check");

    // Package `lez-registry` source files into a temporary git repo so `publish_source` works
    // cleanly even when changes are not yet committed to the parent repo.
    let tmp = tempdir().unwrap();
    let repo_dir = tmp.path().join("src-repo");
    let lez_reg_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let copy_files = [
        "Cargo.toml",
        "Cargo.lock",
        "programs/registry/core/Cargo.toml",
        "programs/registry/core/src/lib.rs",
        "programs/registry/core/src/error.rs",
        "programs/registry/core/src/limits.rs",
        "programs/registry/core/src/seeds.rs",
        "programs/registry/core/src/types.rs",
        "programs/registry/program/Cargo.toml",
        "programs/registry/program/src/lib.rs",
        "programs/registry/guest/Cargo.toml",
        "programs/registry/guest/Cargo.lock",
        "programs/registry/guest/src/bin/registry.rs",
    ];
    for rel in copy_files {
        let src = lez_reg_root.join(rel);
        let dst = repo_dir.join(rel);
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::copy(&src, &dst).unwrap_or_else(|e| panic!("copy {}: {e}", src.display()));
    }

    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo_dir)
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
    git(&["init"]);
    git(&["config", "user.email", "verify@example.com"]);
    git(&["config", "user.name", "Verify"]);
    git(&["add", "."]);
    git(&["commit", "-m", "snapshot"]);
    let commit = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_owned();

    let storage_dir = tmp.path().join("storage");
    let verified_path = tmp.path().join("verified.json");
    let storage: Box<dyn StorageClient> =
        if let Ok(storage_url) = std::env::var("LOGOS_STORAGE_URL") {
            Box::new(LogosStorageRest::new(storage_url).unwrap())
        } else {
            Box::new(LocalDir::new(&storage_dir).unwrap())
        };

    let code_art = publish_source(storage.as_ref(), &repo_dir, &commit)
        .await
        .expect("publish source tarball");

    // Re-use `LocalDir` or `LogosStorageRest` directly through RegistryClient
    let idl_bytes = std::fs::read(lez_reg_root.join("idl/registry.json")).unwrap();
    let header = lez_registry_sdk::read_program_header(&rpc, registry_id)
        .await
        .unwrap()
        .expect("registry header");

    let entry = lez_registry_sdk::Entry {
        program_id: registry_id,
        author: registry_id,
        kind: Kind::Deployer,
        fields: Fields {
            name: "lez-registry".into(),
            version: "0.1.0".into(),
            author_name: "Logos Core".into(),
            description: "Registry".into(),
            tags: vec![],
            idl_cid: String::new(),
            idl_sha256: sha256_bytes(&idl_bytes),
            code_cid: code_art.cid,
            source_url: String::new(),
            commit,
            build: BuildConfig {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "programs/registry/guest/Cargo.toml".into(),
                bin_name: "registry".into(),
            },
            claimed_image_id: header.image_id,
        },
        registered_at_ms: 0,
        updated_at_ms: 0,
        slot: 0,
    };

    let opts = VerifyOptions {
        store_path: Some(verified_path.clone()),
        allow_git_fallback: false,
        build_jobs: 4,
        write_store: true,
    };

    let res = match std::env::var("LOGOS_STORAGE_URL") {
        Ok(url) => {
            let s = LogosStorageRest::new(url).unwrap();
            lez_registry_sdk::verify_entry(&rpc, &s, &entry, &opts)
                .await
                .expect("verify_entry")
        }
        Err(_) => {
            let s = LocalDir::new(&storage_dir).unwrap();
            lez_registry_sdk::verify_entry(&rpc, &s, &entry, &opts)
                .await
                .expect("verify_entry")
        }
    };

    assert!(res.matched, "{}", res.status_message());
    assert!(res.record.is_some());
    assert!(verified_path.exists());
    println!("Verify result: {}", res.status_message());
}

#[allow(dead_code)]
fn _check_error_type(_e: SdkError) {}
