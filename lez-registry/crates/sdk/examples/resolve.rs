//! Example: resolve a program ID to its on-chain metadata, header, and IDL.
//!
//! Usage:
//!   LEZ_REGISTRY_PROGRAM_ID=<registry_id> \
//!   LEZ_SEQUENCER_URL=http://127.0.0.1:3040 \
//!   LOGOS_STORAGE_URL=http://127.0.0.1:8080 \
//!   cargo run -p lez-registry-sdk --example resolve -- <program_id>

use lez_registry_sdk::{
    parse_account_id, IdlStatus, LocalDir, RegistryClient, ResolvedProgram, SequencerHttpClient,
};

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut registry_arg = std::env::var("LEZ_REGISTRY_PROGRAM_ID").ok();
    let mut program_arg = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--registry" => {
                registry_arg = Some(
                    args.next()
                        .ok_or("--registry requires a base58 program ID")?,
                );
            }
            "-h" | "--help" => {
                println!(
                    "Usage: resolve [--registry <registry_id>] <program_id>\n\
                     Env: LEZ_REGISTRY_PROGRAM_ID, LEZ_SEQUENCER_URL (default http://127.0.0.1:3040), \
                     LOGOS_STORAGE_URL (default http://127.0.0.1:8080), LEZ_STORAGE_DIR"
                );
                return Ok(());
            }
            other if program_arg.is_none() => {
                program_arg = Some(other.to_owned());
            }
            other => {
                return Err(format!("unexpected argument '{other}'").into());
            }
        }
    }

    let program_str = program_arg.ok_or("missing <program_id> argument")?;
    let registry_str = registry_arg
        .filter(|s| !s.trim().is_empty())
        .ok_or("missing LEZ_REGISTRY_PROGRAM_ID env var or --registry <id>")?;

    let program_id = parse_account_id(&program_str)?;
    let registry_id = parse_account_id(&registry_str)?;
    let sequencer_url =
        std::env::var("LEZ_SEQUENCER_URL").unwrap_or_else(|_| "http://127.0.0.1:3040".to_owned());
    let storage_url = std::env::var("LOGOS_STORAGE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let storage_dir = std::env::var("LEZ_STORAGE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let resolved: ResolvedProgram = match (storage_url, storage_dir) {
        (None, Some(dir)) => {
            let rpc = SequencerHttpClient::new(&sequencer_url)?;
            let storage = LocalDir::new(dir)?;
            let client = RegistryClient::new(registry_id, rpc, storage);
            client.resolve(program_id).await?
        }
        (url, _) => {
            let url = url.unwrap_or_else(|| "http://127.0.0.1:8080".to_owned());
            let client = RegistryClient::connect(registry_id, &sequencer_url, &url)?;
            client.resolve(program_id).await?
        }
    };

    println!("Program:  {}", resolved.program_id);
    match &resolved.header {
        Some(hdr) => println!(
            "Header:   image_id={} ({})",
            hdr.image_id_hex,
            if hdr.immutable {
                "immutable"
            } else {
                "upgradeable"
            }
        ),
        None => println!("Header:   not a deployed program"),
    }

    match &resolved.deployer_entry {
        Some(entry) => {
            println!(
                "Entry:    {} v{} (slot {})",
                entry.fields.name, entry.fields.version, entry.slot
            );
            println!("Author:   {} ({})", entry.fields.author_name, entry.author);
            println!("Desc:     {}", entry.fields.description);
            if !entry.fields.tags.is_empty() {
                println!("Tags:     {}", entry.fields.tags.join(", "));
            }
            println!("IDL CID:  {}", entry.fields.idl_cid);
            println!("Code CID: {}", entry.fields.code_cid);
            if !entry.fields.source_url.is_empty() {
                println!(
                    "Source:   {} @ {}",
                    entry.fields.source_url, entry.fields.commit
                );
            }
            println!(
                "Build:    tag={} manifest={} bin={}",
                entry.fields.build.docker_tag,
                entry.fields.build.manifest_path,
                entry.fields.build.bin_name
            );
        }
        None => println!("Entry:    no deployer entry registered"),
    }

    match &resolved.local_verification {
        Some(v) => println!(
            "Verified: local match at {} ms ({})",
            v.verified_at_ms,
            if v.immutable {
                "immutable"
            } else {
                "upgradeable"
            }
        ),
        None => println!("Verified: not locally verified for current ImageID"),
    }

    match &resolved.idl {
        IdlStatus::Available { idl, .. } => println!(
            "IDL:      available (name={}, {} messages, {} types)",
            idl.name,
            idl.messages.len(),
            idl.types.len()
        ),
        IdlStatus::Unavailable { reason } => println!("IDL:      unavailable ({reason})"),
    }

    Ok(())
}
