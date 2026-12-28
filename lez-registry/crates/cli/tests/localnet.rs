//! End-to-end CLI tests against a live standalone LEZ sequencer (and optionally Logos Storage).
//!
//! Run with:
//!   LEE_WALLET_HOME_DIR=<wallet_home> \
//!   LEE_WALLET_PASSWORD="" \
//!   LEZ_SEQUENCER_URL=http://127.0.0.1:3040 \
//!   LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id> \
//!   LOGOS_STORAGE_URL=http://127.0.0.1:18088 \
//!   cargo test -p lez-registry-cli --test localnet -j 4 -- --ignored --nocapture

use std::{
    path::Path,
    process::{Command, Output},
};

use chrono::{DateTime, Datelike};
use lez_registry_sdk::AccountId;
use serde_json::Value;
use tempfile::tempdir;

const CLI_BIN: &str = env!("CARGO_BIN_EXE_lez-registry");

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}

fn required_env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("set {key} to run CLI localnet test"))
}

fn run_cli(args: &[&str], registry_id: &str, seq_url: &str, extra_storage_args: &[&str]) -> Output {
    let mut cmd = Command::new(CLI_BIN);
    cmd.args(["--registry", registry_id, "--sequencer-url", seq_url]);
    cmd.args(extra_storage_args);
    cmd.args(args);
    let out = cmd.output().expect("spawn lez-registry CLI");
    println!(
        "$ lez-registry {}\n  exit={:?}\n  stdout={}\n  stderr={}",
        args.join(" "),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    out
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

fn prepare_temp_source_repo(dest: &Path) -> String {
    let lez_reg_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::create_dir_all(dest).unwrap();
    for root_file in ["Cargo.toml", "Cargo.lock"] {
        let src = lez_reg_root.join(root_file);
        let dst = dest.join(root_file);
        std::fs::copy(&src, &dst).unwrap_or_else(|e| panic!("copy {}: {e}", src.display()));
    }
    for sub in [
        "programs/registry/core",
        "programs/registry/program",
        "programs/registry/guest",
    ] {
        copy_dir_excluding_target(&lez_reg_root.join(sub), &dest.join(sub));
    }

    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dest)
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
    git(&["config", "user.email", "cli-test@example.com"]);
    git(&["config", "user.name", "CLI Test"]);
    git(&["add", "."]);
    git(&["commit", "-m", "snapshot"]);
    String::from_utf8(git(&["rev-parse", "HEAD"]).stdout)
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
#[ignore = "requires running standalone localnet sequencer, deployed registry, and Docker (for verify)"]
fn cli_localnet_full_lifecycle() {
    let seq_url = env_or("LEZ_SEQUENCER_URL", "http://127.0.0.1:3040");
    let registry_id = required_env("LEZ_REGISTRY_PROGRAM_ID");
    let fee_payer = env_or("LEZ_FEE_PAYER", "acct1");
    let third_party = env_or("LEZ_THIRD_PARTY_AUTHOR", "acct2");

    let tmp = tempdir().unwrap();
    let src_repo = tmp.path().join("src-repo");
    let commit = prepare_temp_source_repo(&src_repo);
    let verified_store = tmp.path().join("verified.json");
    let idl_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../idl/registry.json");

    let storage_dir = tmp.path().join("storage");
    let storage_url_owned;
    let storage_dir_owned;
    let storage_args: Vec<&str> = if let Ok(url) = std::env::var("LOGOS_STORAGE_URL") {
        storage_url_owned = url;
        vec!["--storage-url", &storage_url_owned]
    } else {
        storage_dir_owned = storage_dir.to_str().unwrap().to_owned();
        vec!["--storage-dir", &storage_dir_owned]
    };

    // 1. Register deployer entry (uploads IDL + source repo tarball)
    let out = run_cli(
        &[
            "--json",
            "register",
            "--program",
            &registry_id,
            "--name",
            "lez-registry",
            "--version",
            "0.1.0",
            "--author-name",
            "Logos Core",
            "--description",
            "Canonical LEZ Program Registry",
            "--tag",
            "registry,infra",
            "--idl",
            idl_path.to_str().unwrap(),
            "--source",
            src_repo.to_str().unwrap(),
            "--commit",
            &commit,
            "--build-tag",
            "r0.1.91.1",
            "--manifest",
            "programs/registry/guest/Cargo.toml",
            "--bin",
            "registry",
            "--fee-payer",
            &fee_payer,
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out.status.code(), Some(0));
    let reg_json = parse_stdout_json(&out);
    assert_eq!(reg_json["kind"], "deployer");
    let idl_cid = reg_json["idl_cid"].as_str().unwrap().to_owned();
    let code_cid = reg_json["code_cid"].as_str().unwrap().to_owned();
    assert!(!idl_cid.is_empty());
    assert!(!code_cid.is_empty());

    // 2. get <registry_id> (JSON + human)
    let out = run_cli(
        &["--json", "get", &registry_id],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out.status.code(), Some(0));
    let get_json = parse_stdout_json(&out);
    assert_eq!(get_json["deployer_entry"]["fields"]["name"], "lez-registry");
    assert_eq!(get_json["idl"]["status"], "available");
    assert_eq!(get_json["idl"]["name"], "registry");
    let reg_ts_ms = get_json["deployer_entry"]["registered_at_ms"]
        .as_u64()
        .unwrap();

    let out_human = run_cli(
        &["get", &registry_id],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_human.status.code(), Some(0));
    let human_stdout = String::from_utf8_lossy(&out_human.stdout);
    assert!(human_stdout.contains("lez-registry v0.1.0 [deployer]"));
    assert!(human_stdout.contains("IDL:      available"));

    // 3. Graceful degradation when storage is unreachable -> exit 0, metadata shown, IDL unavailable
    let out_degraded = Command::new(CLI_BIN)
        .env_remove("LEZ_STORAGE_DIR")
        .args([
            "--registry",
            &registry_id,
            "--sequencer-url",
            &seq_url,
            "--json",
            "--storage-url",
            "http://127.0.0.1:1",
            "get",
            &registry_id,
        ])
        .output()
        .expect("spawn lez-registry CLI");
    assert_eq!(out_degraded.status.code(), Some(0));
    let degraded_json = parse_stdout_json(&out_degraded);
    assert_eq!(
        degraded_json["deployer_entry"]["fields"]["name"],
        "lez-registry"
    );
    assert_eq!(degraded_json["idl"]["status"], "unavailable");

    // 4. Nonexistent program ID -> exit 2
    let missing_id = AccountId::new([0x77; 32]).to_string();
    let out_missing = run_cli(
        &["--json", "get", &missing_id],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_missing.status.code(), Some(2));
    let missing_json = parse_stdout_json(&out_missing);
    assert!(missing_json["deployer_entry"].is_null());

    // 5. Unauthorised deployer attempt (--deployer with --signer acct2 != program header key) -> exit 2
    let out_unauth = run_cli(
        &[
            "--json",
            "register",
            "--program",
            &registry_id,
            "--deployer",
            "--signer",
            &third_party,
            "--fee-payer",
            &fee_payer,
            "--name",
            "spoofed",
            "--version",
            "9.9.9",
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_unauth.status.code(), Some(2));
    let unauth_stderr = String::from_utf8_lossy(&out_unauth.stderr);
    assert!(
        unauth_stderr.contains("refused"),
        "expected refusal message in stderr: {unauth_stderr}"
    );

    // 6. Third-party entry (--signer acct2 without --deployer) -> exit 0
    let out_tp = run_cli(
        &[
            "--json",
            "register",
            "--program",
            &registry_id,
            "--signer",
            &third_party,
            "--fee-payer",
            &fee_payer,
            "--name",
            "registry-mirror",
            "--version",
            "0.1.0",
            "--author-name",
            "Community Reviewer",
            "--tag",
            "community",
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_tp.status.code(), Some(0));
    let tp_json = parse_stdout_json(&out_tp);
    assert_eq!(tp_json["kind"], "third_party");

    // 7. Update with no fields -> exit 2 (no-op)
    let out_noop = run_cli(
        &[
            "update",
            "--program",
            &registry_id,
            "--fee-payer",
            &fee_payer,
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_noop.status.code(), Some(2));

    // 8. Update deployer version & description, verify untouched fields preserved
    let out_upd = run_cli(
        &[
            "--json",
            "update",
            "--program",
            &registry_id,
            "--version",
            "0.1.1",
            "--description",
            "Canonical LEZ Program Registry (updated)",
            "--fee-payer",
            &fee_payer,
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_upd.status.code(), Some(0));

    let out_after = run_cli(
        &["--json", "get", &registry_id],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_after.status.code(), Some(0));
    let after_json = parse_stdout_json(&out_after);
    assert_eq!(after_json["deployer_entry"]["fields"]["version"], "0.1.1");
    assert_eq!(
        after_json["deployer_entry"]["fields"]["description"],
        "Canonical LEZ Program Registry (updated)"
    );
    assert_eq!(after_json["deployer_entry"]["fields"]["idl_cid"], idl_cid);
    assert_eq!(after_json["deployer_entry"]["fields"]["code_cid"], code_cid);
    assert_eq!(
        after_json["deployer_entry"]["fields"]["build"]["bin_name"],
        "registry"
    );

    // 9. list & list --kind third-party
    let out_list = run_cli(&["--json", "list"], &registry_id, &seq_url, &storage_args);
    assert_eq!(out_list.status.code(), Some(0));
    let list_json = parse_stdout_json(&out_list);
    assert!(list_json.as_array().unwrap().len() >= 2);

    let out_list_tp = run_cli(
        &["--json", "list", "--kind", "third-party"],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_list_tp.status.code(), Some(0));
    let list_tp_json = parse_stdout_json(&out_list_tp);
    let tp_arr = list_tp_json.as_array().unwrap();
    assert_eq!(tp_arr.len(), 1);
    assert_eq!(tp_arr[0]["kind"], "third_party");

    // 10. search by text, --author, --tag
    let out_s1 = run_cli(
        &["--json", "search", "lez-registry"],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_s1.status.code(), Some(0));
    assert!(parse_stdout_json(&out_s1)
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "deployer"));

    let out_s2 = run_cli(
        &["--json", "search", "--author", "Community Reviewer"],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_s2.status.code(), Some(0));
    assert_eq!(parse_stdout_json(&out_s2).as_array().unwrap().len(), 1);

    let out_s3 = run_cli(
        &["--json", "search", "--tag", "INFRA"],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_s3.status.code(), Some(0));
    assert!(parse_stdout_json(&out_s3)
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "deployer"));

    // 11. verify <registry_id> (rebuilds from storage tarball inside pinned Docker container)
    let out_verify = run_cli(
        &[
            "--json",
            "--verified-store",
            verified_store.to_str().unwrap(),
            "verify",
            &registry_id,
            "--no-git-fallback",
            "--jobs",
            "4",
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_verify.status.code(), Some(0));
    let ver_json = parse_stdout_json(&out_verify);
    assert_eq!(ver_json["matched"], true);
    assert!(verified_store.exists());

    // 12. verified (no registry/sequencer needed!)
    let out_ver_list = Command::new(CLI_BIN)
        .args([
            "--json",
            "--verified-store",
            verified_store.to_str().unwrap(),
            "verified",
        ])
        .output()
        .unwrap();
    assert_eq!(out_ver_list.status.code(), Some(0));
    let ver_list_json = parse_stdout_json(&out_ver_list);
    assert_eq!(ver_list_json["records"].as_array().unwrap().len(), 1);
    assert_eq!(ver_list_json["records"][0]["program_id"], registry_id);

    // 13. stats --by-month --verified
    let out_stats = run_cli(
        &[
            "--json",
            "--verified-store",
            verified_store.to_str().unwrap(),
            "stats",
            "--by-month",
            "--verified",
        ],
        &registry_id,
        &seq_url,
        &storage_args,
    );
    assert_eq!(out_stats.status.code(), Some(0));
    let stats_json = parse_stdout_json(&out_stats);
    assert!(stats_json["total_entries"].as_u64().unwrap() >= 2);
    assert_eq!(stats_json["locally_verified_entries"].as_u64(), Some(1));

    let dt = DateTime::from_timestamp_millis(reg_ts_ms as i64).unwrap();
    let expected_month = format!("{:04}-{:02}", dt.year(), dt.month());
    let months = stats_json["by_month"].as_array().unwrap();
    assert!(
        months.iter().any(|m| m["month"] == expected_month),
        "expected month {expected_month} in {months:?}"
    );
}
