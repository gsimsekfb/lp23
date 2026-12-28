//! Implementations for each `lez-registry` CLI subcommand.

use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

use futures::{stream, StreamExt};
use lez_registry_sdk::{
    build_register_mentions, encode_register, encode_update, entry_pda_for,
    open_wallet_with_client, parse_account_id, parse_hash32_hex, publish_idl, publish_source,
    publish_source_archive, AccountId, BuildConfig, Fields, HashType, Kind, LezWallet,
    ProgramHeaderInfo, PublishedArtifact, RegistryClient, SdkError, SearchQuery,
    SequencerHttpClient, SequencerRpc, StorageClient, VerifiedStore, VerifyOptions,
};
use tokio::process::Command as TokioCommand;
use wallet::{
    account::{AccountIdWithPrivacy, Label},
    AccountIdentity, AccountMention, ExecutionFailureKind,
};

use crate::{
    output, stats, Cli, CliError, CliStorage, Command, EntryKindFilter, GetArgs, ListArgs,
    RegisterArgs, SearchArgs, StatsArgs, UpdateArgs, VerifyArgs,
};

const HEADER_BATCH_SIZE: usize = 16;

type CliClient = RegistryClient<SequencerHttpClient, CliStorage>;

fn require_registry_id(cli: &Cli) -> Result<AccountId, CliError> {
    let raw = cli
        .registry
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CliError::Usage(
                "missing registry program ID: pass --registry <id> or set LEZ_REGISTRY_PROGRAM_ID"
                    .into(),
            )
        })?;
    Ok(parse_account_id(raw)?)
}

fn connect_client(cli: &Cli) -> Result<(CliClient, SequencerHttpClient), CliError> {
    let registry_id = require_registry_id(cli)?;
    let rpc = SequencerHttpClient::new(&cli.sequencer_url)?;
    let storage = CliStorage::from_cli(cli)?;
    let mut client = RegistryClient::new(registry_id, rpc.clone(), storage);
    if let Some(ref p) = cli.verified_store {
        client = client.with_verified_store(p);
    }
    Ok((client, rpc))
}

fn open_wallet(rpc: &SequencerHttpClient) -> Result<LezWallet, CliError> {
    open_wallet_with_client(rpc).map_err(CliError::Sdk)
}

fn resolve_account_arg(wallet: &LezWallet, raw: &str) -> Result<AccountId, CliError> {
    if let Ok(id) = parse_account_id(raw) {
        return Ok(id);
    }
    match wallet.storage().resolve_label(&Label::new(raw)) {
        Some(AccountIdWithPrivacy::Public(id)) => Ok(id),
        Some(AccountIdWithPrivacy::Private(_)) => Err(CliError::Usage(format!(
            "'{raw}' resolves to a private account; registry operations require a public account"
        ))),
        None => Err(CliError::Usage(format!(
            "'{raw}' is neither a valid base58 AccountId nor a known wallet label"
        ))),
    }
}

async fn verify_unauthorised_tx_reverted(
    client: &CliClient,
    tx_hash: HashType,
    block_id: u64,
    action: &str,
) -> Result<(), CliError> {
    const MAX_ATTEMPTS: usize = 10;
    const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);
    for attempt in 0..MAX_ATTEMPTS {
        if let Some(receipt) = client.rpc().get_transaction_receipt(tx_hash).await? {
            if !receipt.success {
                return Err(CliError::Refused(format!(
                    "unauthorised {action} tx {tx_hash} reverted on block {block_id}"
                )));
            }
            return Err(CliError::UnexpectedAcceptance(format!(
                "SECURITY: unauthorised {action} tx {tx_hash} unexpectedly SUCCEEDED on block {block_id}"
            )));
        }
        if attempt + 1 < MAX_ATTEMPTS {
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
    Err(CliError::UnexpectedAcceptance(format!(
        "unauthorised {action} tx {tx_hash} was submitted on block {block_id} but receipt was unavailable"
    )))
}

fn wallet_has_public_key(wallet: &LezWallet, id: AccountId) -> bool {
    wallet
        .storage()
        .key_chain()
        .public_account_ids()
        .any(|(acct, _)| acct == id)
}

/// Resolves a git ref (or `HEAD`) in `repo_dir` to a full 40-char commit SHA.
pub async fn resolve_git_commit(repo_dir: &Path, commit_ref: &str) -> Result<String, CliError> {
    let trimmed = commit_ref.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return Err(CliError::Usage(format!(
            "invalid git commit reference '{commit_ref}'"
        )));
    }
    let output = TokioCommand::new("git")
        .arg("-C")
        .arg(repo_dir)
        .arg("rev-parse")
        .arg("--verify")
        .arg(format!("{trimmed}^{{commit}}"))
        .output()
        .await?;
    if !output.status.success() {
        return Err(CliError::Usage(format!(
            "git rev-parse failed for '{trimmed}' in {}: {}",
            repo_dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if sha.is_empty() {
        return Err(CliError::Usage(format!(
            "git rev-parse returned empty SHA for '{trimmed}'"
        )));
    }
    Ok(sha)
}

async fn upload_idl<S: StorageClient + ?Sized>(
    storage: &S,
    idl_path: &Path,
) -> Result<PublishedArtifact, CliError> {
    let bytes = std::fs::read(idl_path)?;
    Ok(publish_idl(storage, &bytes).await?)
}

async fn upload_source<S: StorageClient + ?Sized>(
    storage: &S,
    source_path: &Path,
    commit: Option<&str>,
) -> Result<(PublishedArtifact, Option<String>), CliError> {
    if source_path.is_file() {
        let bytes = std::fs::read(source_path)?;
        let art = publish_source_archive(storage, &bytes).await?;
        Ok((art, commit.map(str::to_owned)))
    } else if source_path.is_dir() {
        let commit_ref = commit.unwrap_or("HEAD");
        let sha = resolve_git_commit(source_path, commit_ref).await?;
        let art = publish_source(storage, source_path, &sha).await?;
        Ok((art, Some(sha)))
    } else {
        Err(CliError::Usage(format!(
            "source path '{}' does not exist or is neither a file nor a directory",
            source_path.display()
        )))
    }
}

fn open_verified_store(override_path: Option<&Path>) -> Result<VerifiedStore, CliError> {
    match override_path {
        Some(p) => Ok(VerifiedStore::open(p)),
        None => Ok(VerifiedStore::open_default()?),
    }
}

/// Pure helper that applies optional `UpdateArgs` overrides onto existing `Fields`.
pub fn merge_update_fields(
    base: &Fields,
    args: &UpdateArgs,
    uploaded_idl: Option<&PublishedArtifact>,
    uploaded_source: Option<(&PublishedArtifact, Option<&str>)>,
    parsed_idl_sha256: Option<[u8; 32]>,
    parsed_claimed_image_id: Option<[u8; 32]>,
) -> Fields {
    let mut next = base.clone();

    if let Some(ref v) = args.name {
        next.name.clone_from(v);
    }
    if let Some(ref v) = args.version {
        next.version.clone_from(v);
    }
    if let Some(ref v) = args.author_name {
        next.author_name.clone_from(v);
    }
    if let Some(ref v) = args.description {
        next.description.clone_from(v);
    }
    if args.clear_tags {
        next.tags.clear();
    } else if let Some(ref tags) = args.tags {
        next.tags.clone_from(tags);
    }

    if let Some(idl) = uploaded_idl {
        next.idl_cid.clone_from(&idl.cid);
        next.idl_sha256 = idl.sha256;
    } else if let Some(ref cid) = args.idl_cid {
        next.idl_cid.clone_from(cid);
        next.idl_sha256 = parsed_idl_sha256.unwrap_or([0u8; 32]);
    } else if let Some(sha) = parsed_idl_sha256 {
        next.idl_sha256 = sha;
    }

    if let Some((src, resolved_commit)) = uploaded_source {
        next.code_cid.clone_from(&src.cid);
        if let Some(sha) = resolved_commit {
            next.commit = sha.to_owned();
        }
    } else if let Some(ref cid) = args.code_cid {
        next.code_cid.clone_from(cid);
    }

    if let Some(ref url) = args.source_url {
        next.source_url.clone_from(url);
    }
    if let Some(ref commit) = args.commit {
        if uploaded_source.is_none_or(|(_, resolved)| resolved.is_none()) {
            next.commit.clone_from(commit);
        }
    }
    if let Some(ref tag) = args.build_tag {
        next.build.docker_tag.clone_from(tag);
    }
    if let Some(ref manifest) = args.manifest {
        next.build.manifest_path.clone_from(manifest);
    }
    if let Some(ref bin) = args.bin {
        next.build.bin_name.clone_from(bin);
    }
    if let Some(img) = parsed_claimed_image_id {
        next.claimed_image_id = img;
    }

    next
}

/// Dispatches the parsed CLI command.
pub async fn dispatch(cli: Cli) -> Result<(), CliError> {
    match &cli.command {
        Command::Register(args) => cmd_register(&cli, args).await,
        Command::Update(args) => cmd_update(&cli, args).await,
        Command::Get(args) => cmd_get(&cli, args).await,
        Command::List(args) => cmd_list(&cli, args).await,
        Command::Search(args) => cmd_search(&cli, args).await,
        Command::Verify(args) => cmd_verify(&cli, args).await,
        Command::Verified => cmd_verified(&cli),
        Command::Stats(args) => cmd_stats(&cli, args).await,
    }
}

async fn cmd_register(cli: &Cli, args: &RegisterArgs) -> Result<(), CliError> {
    let (client, rpc) = connect_client(cli)?;
    let wallet = open_wallet(&rpc)?;

    let program_id = resolve_account_arg(&wallet, &args.program)?;
    let signer = match &args.signer {
        Some(s) => resolve_account_arg(&wallet, s)?,
        None => program_id,
    };
    let fee_payer = match &args.fee_payer {
        Some(fp) => Some(resolve_account_arg(&wallet, fp)?),
        None => None,
    };

    let parsed_idl_sha256 = args
        .idl_sha256
        .as_deref()
        .map(parse_hash32_hex)
        .transpose()?;
    let parsed_claimed_image_id = args
        .claimed_image_id
        .as_deref()
        .map(parse_hash32_hex)
        .transpose()?;

    // Pre-check wallet authorization and non-upload fields before mutating storage.
    let unauth_deployer =
        args.deployer && (signer != program_id || !wallet_has_public_key(&wallet, program_id));
    if !unauth_deployer && !wallet_has_public_key(&wallet, signer) {
        return Err(CliError::Usage(format!(
            "wallet does not hold signing key for {signer}; pass --signer <acct> for a third-party entry"
        )));
    }

    let precheck_fields = Fields {
        name: args.name.clone(),
        version: args.version.clone(),
        author_name: args.author_name.clone(),
        description: args.description.clone(),
        tags: args.tags.clone(),
        idl_cid: args.idl_cid.clone().unwrap_or_default(),
        idl_sha256: parsed_idl_sha256.unwrap_or([0u8; 32]),
        code_cid: args.code_cid.clone().unwrap_or_default(),
        source_url: args.source_url.clone(),
        commit: args.commit.clone().unwrap_or_default(),
        build: BuildConfig {
            docker_tag: args.build_tag.clone(),
            manifest_path: args.manifest.clone(),
            bin_name: args.bin.clone(),
        },
        claimed_image_id: parsed_claimed_image_id.unwrap_or([0u8; 32]),
    };
    precheck_fields.validate().map_err(SdkError::from)?;

    // Explicit --deployer mode: if signer does not control the program header key,
    // submit an unsigned deployer tx targeting (program_id, REG) without uploading artifacts.
    if unauth_deployer {
        let effective_payer = fee_payer.or_else(|| (signer != program_id).then_some(signer));
        let Some(payer) = effective_payer else {
            return Err(CliError::Refused(format!(
                "cannot create deployer entry for {program_id}: signer does not control program header key"
            )));
        };

        let slot = match args.slot {
            Some(s) => s,
            None => client.find_next_empty_slot().await?,
        };
        let ts = client.current_timestamp_ms().await?;
        let mentions =
            build_register_mentions(client.registry_id(), program_id, program_id, slot, false);
        let payload = encode_register(program_id, slot, ts, precheck_fields)?;

        match wallet
            .send_pub_tx_paid_by(mentions, 0, payload, Some(payer))
            .await
        {
            Err(ExecutionFailureKind::SimulatedRevert(reason)) => {
                return Err(CliError::Refused(format!(
                    "unauthorised deployer registration refused in simulation: {reason}"
                )));
            }
            Err(other) => {
                return Err(CliError::Sdk(SdkError::Wallet(format!("{other:#}"))));
            }
            Ok(tx_hash) => {
                let (_, block_id) = wallet.poll_transaction(tx_hash).await.map_err(|e| {
                    CliError::Sdk(SdkError::Wallet(format!("polling tx {tx_hash}: {e:#}")))
                })?;
                verify_unauthorised_tx_reverted(
                    &client,
                    tx_hash,
                    block_id,
                    "deployer registration",
                )
                .await?;
            }
        }
    }

    let (idl_cid, idl_sha256) = if let Some(ref path) = args.idl {
        let art = upload_idl(client.storage(), path).await?;
        (art.cid, art.sha256)
    } else {
        let cid = args.idl_cid.clone().unwrap_or_default();
        let sha = parsed_idl_sha256.unwrap_or([0u8; 32]);
        (cid, sha)
    };

    let (code_cid, commit) = if let Some(ref path) = args.source {
        let (art, resolved_commit) =
            upload_source(client.storage(), path, args.commit.as_deref()).await?;
        (
            art.cid,
            resolved_commit
                .or_else(|| args.commit.clone())
                .unwrap_or_default(),
        )
    } else {
        (
            args.code_cid.clone().unwrap_or_default(),
            args.commit.clone().unwrap_or_default(),
        )
    };

    let claimed_image_id = match parsed_claimed_image_id {
        Some(img) => img,
        None => client
            .get_header(program_id)
            .await?
            .map_or([0u8; 32], |h| h.image_id),
    };

    let fields = Fields {
        name: args.name.clone(),
        version: args.version.clone(),
        author_name: args.author_name.clone(),
        description: args.description.clone(),
        tags: args.tags.clone(),
        idl_cid: idl_cid.clone(),
        idl_sha256,
        code_cid: code_cid.clone(),
        source_url: args.source_url.clone(),
        commit,
        build: BuildConfig {
            docker_tag: args.build_tag.clone(),
            manifest_path: args.manifest.clone(),
            bin_name: args.bin.clone(),
        },
        claimed_image_id,
    };
    fields.validate().map_err(SdkError::from)?;

    let receipt = match args.slot {
        Some(slot) => {
            client
                .register_at_slot(&wallet, program_id, signer, fee_payer, slot, fields)
                .await?
        }
        None => {
            client
                .register(&wallet, program_id, signer, fee_payer, fields)
                .await?
        }
    };

    output::print_register(&receipt, &idl_cid, &code_cid, cli.json);
    Ok(())
}

async fn cmd_update(cli: &Cli, args: &UpdateArgs) -> Result<(), CliError> {
    if !args.has_any_update() {
        return Err(CliError::NoOp("no fields specified to update".into()));
    }

    let (client, rpc) = connect_client(cli)?;
    let wallet = open_wallet(&rpc)?;

    let program_id = resolve_account_arg(&wallet, &args.program)?;
    let signer = match &args.signer {
        Some(s) => resolve_account_arg(&wallet, s)?,
        None => program_id,
    };
    let fee_payer = match &args.fee_payer {
        Some(fp) => Some(resolve_account_arg(&wallet, fp)?),
        None => None,
    };

    let parsed_idl_sha256 = args
        .idl_sha256
        .as_deref()
        .map(parse_hash32_hex)
        .transpose()?;
    let parsed_claimed_image_id = args
        .claimed_image_id
        .as_deref()
        .map(parse_hash32_hex)
        .transpose()?;

    // Explicit --deployer mode without the program header key -> submit unsigned deployer update
    // so the sequencer refuses it (exit code 2).
    if args.deployer && (signer != program_id || !wallet_has_public_key(&wallet, program_id)) {
        let existing = client
            .get_deployer_entry(program_id)
            .await?
            .ok_or_else(|| {
                CliError::NotFound(format!("no deployer entry found for program {program_id}"))
            })?;
        let effective_payer = fee_payer.or_else(|| (signer != program_id).then_some(signer));
        let Some(payer) = effective_payer else {
            return Err(CliError::Refused(format!(
                "cannot update deployer entry for {program_id}: signer does not control program header key"
            )));
        };

        let merged = merge_update_fields(
            &existing.fields,
            args,
            None,
            None,
            parsed_idl_sha256,
            parsed_claimed_image_id,
        );
        merged.validate().map_err(SdkError::from)?;

        let ts = client.current_timestamp_ms().await?;
        let entry_addr = entry_pda_for(client.registry_id(), program_id, program_id);
        let mentions = vec![
            AccountMention {
                identity: AccountIdentity::PublicNoSign(program_id),
                program_account_id: client.registry_id(),
                authorizes: false,
                address_openings: BTreeSet::new(),
            },
            AccountMention {
                identity: AccountIdentity::PublicNoSign(entry_addr),
                program_account_id: client.registry_id(),
                authorizes: false,
                address_openings: BTreeSet::new(),
            },
        ];
        let payload = encode_update(program_id, ts, merged)?;

        match wallet
            .send_pub_tx_paid_by(mentions, 0, payload, Some(payer))
            .await
        {
            Err(ExecutionFailureKind::SimulatedRevert(reason)) => {
                return Err(CliError::Refused(format!(
                    "unauthorised deployer update refused in simulation: {reason}"
                )));
            }
            Err(other) => {
                return Err(CliError::Sdk(SdkError::Wallet(format!("{other:#}"))));
            }
            Ok(tx_hash) => {
                let (_, block_id) = wallet.poll_transaction(tx_hash).await.map_err(|e| {
                    CliError::Sdk(SdkError::Wallet(format!("polling tx {tx_hash}: {e:#}")))
                })?;
                verify_unauthorised_tx_reverted(&client, tx_hash, block_id, "deployer update")
                    .await?;
            }
        }
    }

    if !wallet_has_public_key(&wallet, signer) {
        return Err(CliError::Usage(format!(
            "wallet does not hold signing key for {signer}"
        )));
    }

    let existing = if signer == program_id {
        client.get_deployer_entry(program_id).await?
    } else {
        client.get_third_party_entry(program_id, signer).await?
    }
    .ok_or_else(|| {
        CliError::NotFound(format!(
            "no registry entry found for program {program_id} authored by {signer}"
        ))
    })?;

    let uploaded_idl = match &args.idl {
        Some(path) => Some(upload_idl(client.storage(), path).await?),
        None => None,
    };
    let uploaded_source = match &args.source {
        Some(path) => Some(upload_source(client.storage(), path, args.commit.as_deref()).await?),
        None => None,
    };

    let merged = merge_update_fields(
        &existing.fields,
        args,
        uploaded_idl.as_ref(),
        uploaded_source
            .as_ref()
            .map(|(art, commit)| (art, commit.as_deref())),
        parsed_idl_sha256,
        parsed_claimed_image_id,
    );
    merged.validate().map_err(SdkError::from)?;

    let idl_cid = merged.idl_cid.clone();
    let code_cid = merged.code_cid.clone();
    let receipt = client
        .update(&wallet, program_id, signer, fee_payer, merged)
        .await?;

    output::print_update(&receipt, &idl_cid, &code_cid, cli.json);
    Ok(())
}

async fn cmd_get(cli: &Cli, args: &GetArgs) -> Result<(), CliError> {
    let (client, _) = connect_client(cli)?;
    let program_id = parse_account_id(&args.program_id)?;

    if let Some(ref author_str) = args.author {
        let author = parse_account_id(author_str)?;
        let entry = if author == program_id {
            client.get_deployer_entry(program_id).await?
        } else {
            client.get_third_party_entry(program_id, author).await?
        }
        .ok_or_else(|| {
            CliError::NotFound(format!(
                "no registry entry found for program {program_id} authored by {author}"
            ))
        })?;
        let resolved = client.resolve_entry(&entry).await?;
        output::print_resolved_entry(&resolved, args.show_idl, cli.json);
        return Ok(());
    }

    let resolved = client.resolve(program_id).await?;
    let third_party = if resolved.deployer_entry.is_none() || args.include_third_party {
        client.third_party_entries(program_id).await?
    } else {
        Vec::new()
    };

    output::print_resolved(&resolved, &third_party, args.show_idl, cli.json);
    if resolved.deployer_entry.is_none() && third_party.is_empty() {
        return Err(CliError::GetNotFound);
    }
    Ok(())
}

async fn cmd_list(cli: &Cli, args: &ListArgs) -> Result<(), CliError> {
    let (client, _) = connect_client(cli)?;
    let mut entries = client.list().await?;

    match args.kind {
        EntryKindFilter::All => {}
        EntryKindFilter::Deployer => entries.retain(|e| e.kind == Kind::Deployer),
        EntryKindFilter::ThirdParty => entries.retain(|e| e.kind == Kind::ThirdParty),
    }
    if let Some(limit) = args.limit {
        entries.truncate(limit);
    }

    output::print_entries(&entries, cli.json);
    Ok(())
}

async fn cmd_search(cli: &Cli, args: &SearchArgs) -> Result<(), CliError> {
    let has_text = args.query.as_deref().is_some_and(|s| !s.trim().is_empty());
    let has_author = args.author.as_deref().is_some_and(|s| !s.trim().is_empty());
    let has_tag = args.tag.as_deref().is_some_and(|s| !s.trim().is_empty());
    if !has_text && !has_author && !has_tag {
        return Err(CliError::Usage(
            "provide a search query, --author, or --tag".into(),
        ));
    }

    let (client, _) = connect_client(cli)?;
    let mut q = SearchQuery::default();
    if let Some(ref t) = args.query {
        q.text = Some(t.clone());
    }
    if let Some(ref a) = args.author {
        q = q.with_author(a.clone());
    }
    if let Some(ref tag) = args.tag {
        q = q.with_tag(tag.clone());
    }

    let matches = client.search(&q).await?;
    output::print_entries(&matches, cli.json);
    Ok(())
}

async fn cmd_verify(cli: &Cli, args: &VerifyArgs) -> Result<(), CliError> {
    let (client, _) = connect_client(cli)?;
    let program_id = parse_account_id(&args.program_id)?;

    let effective_store_path = match &cli.verified_store {
        Some(p) => Some(p.clone()),
        None => VerifiedStore::default_path().ok(),
    };

    let opts = VerifyOptions {
        store_path: cli.verified_store.clone(),
        allow_git_fallback: !args.no_git_fallback,
        build_jobs: args.jobs.max(1),
        write_store: !args.no_save,
    };

    let result = if let Some(ref author_str) = args.author {
        let author = parse_account_id(author_str)?;
        let entry = if author == program_id {
            client.get_deployer_entry(program_id).await?
        } else {
            client.get_third_party_entry(program_id, author).await?
        }
        .ok_or_else(|| {
            CliError::NotFound(format!(
                "no registry entry found for program {program_id} authored by {author}"
            ))
        })?;
        client.verify_entry(&entry, &opts).await?
    } else {
        client.verify(program_id, &opts).await?
    };

    let store_str = effective_store_path
        .as_deref()
        .map(|p| p.display().to_string());
    output::print_verify(&result, store_str.as_deref(), cli.json);

    if result.matched {
        Ok(())
    } else {
        Err(CliError::VerifyMismatch)
    }
}

fn cmd_verified(cli: &Cli) -> Result<(), CliError> {
    let store = open_verified_store(cli.verified_store.as_deref())?;
    let records = store.list()?;
    output::print_verified_list(&store.path().display().to_string(), &records, cli.json);
    Ok(())
}

async fn cmd_stats(cli: &Cli, args: &StatsArgs) -> Result<(), CliError> {
    let (client, _) = connect_client(cli)?;
    let entries = client.list().await?;

    let verified_ctx = if args.verified {
        let store_map = match open_verified_store(cli.verified_store.as_deref()) {
            Ok(store) => store.load()?,
            Err(_) => Default::default(),
        };

        let unique_programs: Vec<AccountId> = entries
            .iter()
            .map(|e| e.program_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let header_results = stream::iter(unique_programs.into_iter().map(|pid| {
            let c = &client;
            async move {
                let hdr = c.get_header(pid).await?;
                Ok::<(AccountId, Option<ProgramHeaderInfo>), SdkError>((pid, hdr))
            }
        }))
        .buffered(HEADER_BATCH_SIZE)
        .collect::<Vec<_>>()
        .await;

        let mut headers = HashMap::new();
        for res in header_results {
            let (pid, hdr) = res?;
            headers.insert(pid, hdr);
        }

        Some(stats::VerifiedContext {
            headers,
            store: store_map,
        })
    } else {
        None
    };

    let report = stats::compute_stats(&entries, verified_ctx.as_ref(), args.by_month);
    output::print_stats(&report, cli.json);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use lez_registry_sdk::{hash32_to_hex, BuildConfigSnapshot, SourceOrigin, VerifiedRecord};
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    fn base_fields() -> Fields {
        Fields {
            name: "orig".into(),
            version: "0.1.0".into(),
            author_name: "Alice".into(),
            description: "Original description".into(),
            tags: vec!["defi".into(), "old".into()],
            idl_cid: "old-idl".into(),
            idl_sha256: [1; 32],
            code_cid: "old-code".into(),
            source_url: "https://example.com/old".into(),
            commit: "1111".into(),
            build: BuildConfig {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "guest/Cargo.toml".into(),
                bin_name: "orig".into(),
            },
            claimed_image_id: [2; 32],
        }
    }

    #[test]
    fn merge_update_fields_preserves_untouched_and_applies_overrides() {
        let base = base_fields();
        let cli = Cli::try_parse_from([
            "lez-registry",
            "update",
            "--program",
            "p",
            "--version",
            "0.2.0",
            "--description",
            "New desc",
            "--clear-tags",
        ])
        .unwrap();
        let Command::Update(args) = cli.command else {
            panic!("expected Update");
        };

        let merged = merge_update_fields(&base, &args, None, None, None, None);
        assert_eq!(merged.name, "orig");
        assert_eq!(merged.version, "0.2.0");
        assert_eq!(merged.description, "New desc");
        assert!(merged.tags.is_empty());
        assert_eq!(merged.idl_cid, "old-idl");
        assert_eq!(merged.idl_sha256, [1; 32]);
        assert_eq!(merged.code_cid, "old-code");
        assert_eq!(merged.build, base.build);

        let uploaded_idl = PublishedArtifact {
            cid: "new-idl".into(),
            sha256: [9; 32],
            bytes_len: 10,
        };
        let uploaded_src = PublishedArtifact {
            cid: "new-src".into(),
            sha256: [8; 32],
            bytes_len: 20,
        };
        let merged2 = merge_update_fields(
            &merged,
            &args,
            Some(&uploaded_idl),
            Some((&uploaded_src, Some("2222"))),
            None,
            Some([7; 32]),
        );
        assert_eq!(merged2.idl_cid, "new-idl");
        assert_eq!(merged2.idl_sha256, [9; 32]);
        assert_eq!(merged2.code_cid, "new-src");
        assert_eq!(merged2.commit, "2222");
        assert_eq!(merged2.claimed_image_id, [7; 32]);

        // Updating --idl-cid without --idl-sha256 resets stale idl_sha256 to zeros
        let cli_cid = Cli::try_parse_from([
            "lez-registry",
            "update",
            "--program",
            "p",
            "--idl-cid",
            "other-idl-cid",
        ])
        .unwrap();
        let Command::Update(args_cid) = cli_cid.command else {
            panic!("expected Update");
        };
        let merged_cid = merge_update_fields(&base, &args_cid, None, None, None, None);
        assert_eq!(merged_cid.idl_cid, "other-idl-cid");
        assert_eq!(merged_cid.idl_sha256, [0u8; 32]);
    }

    #[tokio::test]
    async fn resolve_git_commit_resolves_head_and_rejects_flags() {
        let dir = tempdir().unwrap();
        let run_git = |args: &[&str]| {
            let out = StdCommand::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            out
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "t@example.com"]);
        run_git(&["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("README.md"), "hi\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        let sha = resolve_git_commit(dir.path(), "HEAD").await.unwrap();
        assert_eq!(sha.len(), 40);
        assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));

        assert!(resolve_git_commit(dir.path(), "--exec=evil").await.is_err());
        assert!(resolve_git_commit(dir.path(), "deadbeefdeadbeef")
            .await
            .is_err());
    }

    #[test]
    fn cmd_verified_reads_local_store_without_network() {
        let dir = tempdir().unwrap();
        let store_path = dir.path().join("verified.json");
        let store = VerifiedStore::open(&store_path);
        let prog = AccountId::new([5; 32]);
        let img = [0xaa; 32];
        store
            .record(VerifiedRecord {
                program_id: prog.to_string(),
                image_id: hash32_to_hex(&img),
                immutable: true,
                verified_at_ms: 1_767_225_600_000,
                source_origin: SourceOrigin::StorageCid { cid: "c1".into() },
                commit: "abc".into(),
                build: BuildConfigSnapshot {
                    docker_tag: "r0.1.91.1".into(),
                    manifest_path: "guest/Cargo.toml".into(),
                    bin_name: "p".into(),
                },
                entry_author: prog.to_string(),
                entry_kind: "deployer".into(),
            })
            .unwrap();

        let cli = Cli::try_parse_from([
            "lez-registry",
            "--verified-store",
            store_path.to_str().unwrap(),
            "--json",
            "verified",
        ])
        .unwrap();
        cmd_verified(&cli).unwrap();
    }
}
