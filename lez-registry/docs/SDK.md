# LEZ Program Registry — SDK Guide

This guide covers integrating `lez-registry-sdk` (Rust) and `lez_registry_module` (Logos Core Module) into wallets, explorers, and developer tools.

## 1. Worked Example: Program ID → Metadata + IDL

The most common integration path is resolving an opaque on-chain program ID to its human-readable metadata, loader header (`image_id`, `immutable`), local verification status, and parsed SPEL v2 IDL.

A runnable version lives at [`crates/sdk/examples/resolve.rs`](../crates/sdk/examples/resolve.rs):

```bash
LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id> \
LEZ_SEQUENCER_URL=http://127.0.0.1:3040 \
LOGOS_STORAGE_URL=http://127.0.0.1:8080 \
cargo run -p lez-registry-sdk --example resolve -- <program_id>
```

### Step-by-step Rust code

```rust
use lez_registry_sdk::{parse_account_id, IdlStatus, RegistryClient, SearchQuery};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Parse base58 program IDs and connect to sequencer + Logos Storage.
    let registry_id = parse_account_id(&std::env::var("LEZ_REGISTRY_PROGRAM_ID")?)?;
    let program_id = parse_account_id(&std::env::args().nth(1).expect("program_id arg"))?;
    let client = RegistryClient::connect(
        registry_id,
        "http://127.0.0.1:3040",
        "http://127.0.0.1:8080",
    )?;

    // 2. Resolve header, deployer entry, local verification, and IDL in one call.
    //    If Logos Storage is down, the CID is missing, the SHA-256 mismatches,
    //    or the JSON fails SPEL v2 parsing, `resolve` STILL returns Ok(...)
    //    with `idl = IdlStatus::Unavailable { reason }`.
    let resolved = client.resolve(program_id).await?;

    // 3. Check on-chain deployment status (program_loader header).
    match &resolved.header {
        Some(hdr) => println!(
            "Deployed: image_id={} ({})",
            hdr.image_id_hex,
            if hdr.immutable { "immutable" } else { "upgradeable" }
        ),
        None => println!("Warning: not a deployed program"),
    }

    // 4. Read canonical deployer metadata (only writable by program_id's key).
    if let Some(entry) = &resolved.deployer_entry {
        println!("{} v{} by {}", entry.fields.name, entry.fields.version, entry.fields.author_name);
        println!("Description: {}", entry.fields.description);
        println!("Tags: {}", entry.fields.tags.join(", "));
        println!("IDL CID: {}  Code CID: {}", entry.fields.idl_cid, entry.fields.code_cid);
    }

    // 5. Check local source verification mark (keyed by (program_id, image_id)).
    if let Some(v) = &resolved.local_verification {
        println!("Locally verified at {} ms (immutable={})", v.verified_at_ms, v.immutable);
    }

    // 6. Inspect the parsed SPEL v2 IDL (graceful degradation).
    match &resolved.idl {
        IdlStatus::Available { idl, .. } => {
            println!("IDL '{}' ({} messages, {} types)", idl.name, idl.messages.len(), idl.types.len());
            for msg in &idl.messages {
                println!("  - {}", msg.name);
            }
        }
        IdlStatus::Unavailable { reason } => {
            println!("IDL unavailable (metadata still valid): {reason}");
        }
    }

    // 7. Optional: inspect community third-party entries for the same program.
    let tp = client.third_party_entries(program_id).await?;
    println!("Third-party entries: {}", tp.len());

    // 8. Optional: discover programs client-side without an indexer.
    let matches = client
        .search(&SearchQuery::text("token").with_tag("defi"))
        .await?;
    println!("Search matches: {}", matches.len());

    Ok(())
}
```

### Checking graceful degradation

Stop your storage node (or point `LOGOS_STORAGE_URL=http://127.0.0.1:1`) and re-run the example:

```bash
LOGOS_STORAGE_URL=http://127.0.0.1:1 \
LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id> \
cargo run -p lez-registry-sdk --example resolve -- <program_id>
```

The command succeeds and prints all on-chain metadata and header details with:

```text
IDL:      unavailable (storage fetch failed: ...)
```

## 2. Publishing, Registering, and Updating

```rust
use lez_registry_sdk::{
    open_wallet_with_client, publish_idl, publish_source, BuildConfig, Fields, RegistryClient,
};

let wallet = open_wallet_with_client(client.rpc())?;
let idl_bytes = std::fs::read("idl/registry.json")?;
let idl_art = publish_idl(client.storage(), &idl_bytes).await?;
let code_art = publish_source(client.storage(), ".", "<commit-sha>").await?;

let header = client.get_header(program_id).await?.expect("deployed");
let fields = Fields {
    name: "my-program".into(),
    version: "0.1.0".into(),
    author_name: "Alice".into(),
    description: "Example LEZ program".into(),
    tags: vec!["example".into()],
    idl_cid: idl_art.cid,
    idl_sha256: idl_art.sha256,
    code_cid: code_art.cid,
    source_url: "https://github.com/example/my-program".into(),
    commit: "<commit-sha>".into(),
    build: BuildConfig {
        docker_tag: "r0.1.91.1".into(),
        manifest_path: "guest/Cargo.toml".into(),
        bin_name: "my_program".into(),
    },
    claimed_image_id: header.image_id,
};

// Signer == program_id writes a Kind::Deployer entry.
// Any other signer writes a Kind::ThirdParty entry.
let receipt = client
    .register(&wallet, program_id, signer_id, Some(fee_payer_id), fields.clone())
    .await?;

// Only the original registering author can update the entry.
let mut updated = fields;
updated.version = "0.1.1".into();
client
    .update(&wallet, program_id, signer_id, Some(fee_payer_id), updated)
    .await?;
```

`register` automatically scans for the first empty enumeration slot, reads the on-chain clock for `ts`, and retries once on a concurrent slot race.

## 3. Local Source Verification

```rust
use lez_registry_sdk::VerifyOptions;

let opts = VerifyOptions {
    store_path: None, // defaults to ~/.config/lez-registry/verified.json
    allow_git_fallback: true,
    build_jobs: 4,
    write_store: true,
};
let result = client.verify(program_id, &opts).await?;
println!("{}", result.status_message());
```

`verify` fetches the source tarball from `code_cid` (falling back to `source_url` + `commit` only if enabled), runs `cargo risczero build` inside the pinned `docker_tag` container with `--locked`, compares the rebuilt ImageID to the **on-chain loader header `image_id`**, and saves a local mark keyed by `(program_id, image_id)`.

## 4. Custom RPC and Storage Backends

`RegistryClient<R, S>` is generic over `SequencerRpc` and `StorageClient`:

- Default HTTP RPC: `SequencerHttpClient::new(url)`
- Default storage: `LogosStorageRest::new(url)`
- Offline/test storage: `LocalDir::new(path)`

Implement either trait to unit-test consumers without a running sequencer or storage node.

## 5. Consuming from Logos Core (`lez_registry_module`)

C++/QML/Logos applications call the universal module API, where every method returns a JSON map `{status, error, ...}`:

| Method | Signature | Description |
|---|---|---|
| `configure` | `configure(registry_program_id)` | Persist and activate the registry program ID in module storage |
| `programInfo` | `programInfo()` | Registry deployment header, sequencer fingerprint & storage availability |
| `resolve` | `resolve(program_id)` | O(1) header, deployer entry, local verification, and IDL (degrades gracefully if `storage_module` is absent) |
| `thirdPartyEntries` | `thirdPartyEntries(program_id)` | Enumerate community third-party entries for `program_id` |
| `getEntry` | `getEntry(program_id, author)` | Deployer entry if `author == ""`, else third-party entry |
| `list` | `list()` | All entries across contiguous slots `0..first_empty` |
| `search` | `search(query, author, tag)` | Case-insensitive client-side filtering (exact match for `tag`) |
| `fetchIdl` | `fetchIdl(cid, expected_sha256_hex)` | Fetch & validate SPEL v2 IDL from `storage_module` |
| `registerEntry` | `registerEntry(request_json, fee_payer_id)` | Validate, upload optional inline `idlJson`, submit, and retry once on slot race |
| `update` | `update(request_json, fee_payer_id)` | Validate, upload optional inline `idlJson` (replacing prior `idlCid`), and submit update |

Note: `registerEntry` avoids the C++ reserved keyword `register`.
