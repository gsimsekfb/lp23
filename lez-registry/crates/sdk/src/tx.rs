//! Transaction builders and submission helpers for `Register` and `Update`.

use std::{collections::BTreeSet, time::Duration};

use common::{block::TransactionReceipt, HashType};
use lee_core::account::AccountId;
use registry_core::{
    seeds::{dep_pda, slot_pda, tp_pda},
    Fields, Kind, Message,
};
use sequencer_service_rpc::SequencerClient;
use wallet::{AccountIdentity, AccountMention, ExecutionFailureKind, WalletCore};

use crate::{
    client::RegistryClient,
    error::{Result, SdkError},
    rpc::{SequencerHttpClient, SequencerRpc},
    storage::StorageClient,
};

/// Wallet handle over the LEZ sequencer RPC client.
pub type LezWallet = WalletCore<SequencerClient>;

/// Opens the wallet configured by `LEE_WALLET_HOME_DIR` / `LEE_WALLET_PASSWORD` bound to `rpc`
/// so wallet queries/submissions share the exact sequencer endpoint as [`RegistryClient`].
pub fn open_wallet_with_client(rpc: &SequencerHttpClient) -> Result<LezWallet> {
    WalletCore::from_env_with_client(rpc.inner().clone())
        .map_err(|e| SdkError::Wallet(format!("failed to open wallet: {e:#}")))
}

/// Opens the wallet configured by `LEE_WALLET_HOME_DIR` / `LEE_WALLET_PASSWORD`
/// (same environment variables as `wallet` and `spel`).
///
/// Honors `LEZ_SEQUENCER_URL` if set and non-empty so transactions are submitted to the same
/// sequencer endpoint as `RegistryClient`.
pub fn open_wallet_from_env() -> Result<LezWallet> {
    if let Ok(url) = std::env::var("LEZ_SEQUENCER_URL") {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            let rpc = SequencerHttpClient::new(trimmed)?;
            return open_wallet_with_client(&rpc);
        }
    }
    let config_path = wallet::utils::fetch_config_path()
        .map_err(|e| SdkError::Wallet(format!("failed to locate wallet config: {e:#}")))?;
    let storage_path = wallet::utils::fetch_persistent_storage_path()
        .map_err(|e| SdkError::Wallet(format!("failed to locate wallet storage: {e:#}")))?;
    let password = wallet::utils::read_password(&storage_path)
        .map_err(|e| SdkError::Wallet(format!("failed to read wallet password: {e:#}")))?;
    WalletCore::new_update_chain(config_path, storage_path, None, &password)
        .map_err(|e| SdkError::Wallet(format!("failed to open wallet: {e:#}")))
}

/// Returns the entry PDA address that a `Register` or `Update` signed by `signer` targets.
#[must_use]
pub fn entry_pda_for(
    registry_id: AccountId,
    program_id: AccountId,
    signer: AccountId,
) -> AccountId {
    if signer == program_id {
        dep_pda(&registry_id, &program_id)
    } else {
        tp_pda(&registry_id, &program_id, &signer)
    }
}

/// Builds the 3-actor access list for `Message::Register`:
/// 0. `(signer, registry_id)` (root)
/// 1. `(entry_pda, registry_id)` (PDA seed-granted internally by Hop 1)
/// 2. `(slot_pda, registry_id)` (PDA seed-granted internally by Hop 2)
#[must_use]
pub fn build_register_mentions(
    registry_id: AccountId,
    program_id: AccountId,
    signer: AccountId,
    slot: u64,
    authorize_signer: bool,
) -> Vec<AccountMention> {
    let entry_addr = entry_pda_for(registry_id, program_id, signer);
    let slot_addr = slot_pda(&registry_id, slot);
    vec![
        AccountMention {
            identity: if authorize_signer {
                AccountIdentity::Public(signer)
            } else {
                AccountIdentity::PublicNoSign(signer)
            },
            program_account_id: registry_id,
            authorizes: authorize_signer,
            address_openings: BTreeSet::new(),
        },
        AccountMention {
            identity: AccountIdentity::PublicNoSign(entry_addr),
            program_account_id: registry_id,
            authorizes: false,
            address_openings: BTreeSet::new(),
        },
        AccountMention {
            identity: AccountIdentity::PublicNoSign(slot_addr),
            program_account_id: registry_id,
            authorizes: false,
            address_openings: BTreeSet::new(),
        },
    ]
}

/// Builds the 2-actor access list for `Message::Update`:
/// 0. `(signer, registry_id)` (root)
/// 1. `(entry_pda, registry_id)` (PDA seed-granted internally by Hop 1)
#[must_use]
pub fn build_update_mentions(
    registry_id: AccountId,
    program_id: AccountId,
    signer: AccountId,
) -> Vec<AccountMention> {
    let entry_addr = entry_pda_for(registry_id, program_id, signer);
    vec![
        AccountMention {
            identity: AccountIdentity::Public(signer),
            program_account_id: registry_id,
            authorizes: true,
            address_openings: BTreeSet::new(),
        },
        AccountMention {
            identity: AccountIdentity::PublicNoSign(entry_addr),
            program_account_id: registry_id,
            authorizes: false,
            address_openings: BTreeSet::new(),
        },
    ]
}

/// Validates `fields` and Borsh-encodes `Message::Register`.
pub fn encode_register(
    program_id: AccountId,
    slot: u64,
    ts: u64,
    fields: Fields,
) -> Result<Vec<u8>> {
    fields.validate()?;
    let msg = Message::register(program_id, slot, ts, fields);
    borsh::to_vec(&msg).map_err(|e| SdkError::Decode(format!("encoding Register message: {e}")))
}

/// Validates `fields` and Borsh-encodes `Message::Update`.
pub fn encode_update(program_id: AccountId, ts: u64, fields: Fields) -> Result<Vec<u8>> {
    fields.validate()?;
    let msg = Message::update(program_id, ts, fields);
    borsh::to_vec(&msg).map_err(|e| SdkError::Decode(format!("encoding Update message: {e}")))
}

/// Receipt returned after a successful `Register` transaction lands on chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterReceipt {
    pub tx_hash: HashType,
    pub block_id: u64,
    pub entry_address: AccountId,
    pub slot: u64,
    pub kind: Kind,
    pub ts: u64,
    pub retried_slot_race: bool,
}

/// Receipt returned after a successful `Update` transaction lands on chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReceipt {
    pub tx_hash: HashType,
    pub block_id: u64,
    pub entry_address: AccountId,
    pub ts: u64,
}

impl<R: SequencerRpc, S: StorageClient> RegistryClient<R, S> {
    async fn wait_for_receipt(&self, tx_hash: HashType) -> Result<TransactionReceipt> {
        const MAX_ATTEMPTS: usize = 10;
        const POLL_INTERVAL: Duration = Duration::from_millis(200);
        for attempt in 0..MAX_ATTEMPTS {
            if let Some(receipt) = self.rpc().get_transaction_receipt(tx_hash).await? {
                return Ok(receipt);
            }
            if attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }
        Err(SdkError::Rpc(format!(
            "transaction receipt for {tx_hash} unavailable after {MAX_ATTEMPTS} attempts"
        )))
    }

    /// Registers `program_id` in the first available slot, reading the clock for `ts` and
    /// retrying once if the chosen slot was claimed concurrently before inclusion.
    pub async fn register(
        &self,
        wallet: &LezWallet,
        program_id: AccountId,
        signer: AccountId,
        fee_payer: Option<AccountId>,
        fields: Fields,
    ) -> Result<RegisterReceipt> {
        fields.validate()?;
        let initial_slot = self.find_next_empty_slot().await?;
        self.register_at_slot(wallet, program_id, signer, fee_payer, initial_slot, fields)
            .await
    }

    /// Like [`Self::register`], starting from `initial_slot` (retrying once on a slot race).
    pub async fn register_at_slot(
        &self,
        wallet: &LezWallet,
        program_id: AccountId,
        signer: AccountId,
        fee_payer: Option<AccountId>,
        initial_slot: u64,
        fields: Fields,
    ) -> Result<RegisterReceipt> {
        fields.validate()?;
        let kind = if signer == program_id {
            Kind::Deployer
        } else {
            Kind::ThirdParty
        };
        let entry_address = entry_pda_for(self.registry_id(), program_id, signer);
        let mut slot = initial_slot;

        for attempt in 0..2 {
            let ts = self.current_timestamp_ms().await?;
            let mentions =
                build_register_mentions(self.registry_id(), program_id, signer, slot, true);
            let payload = encode_register(program_id, slot, ts, fields.clone())?;

            let tx_hash = match wallet
                .send_pub_tx_paid_by(mentions, 0, payload, fee_payer)
                .await
            {
                Ok(h) => h,
                Err(ExecutionFailureKind::SimulatedRevert(reason)) => {
                    if attempt == 0
                        && (reason.contains("slot already occupied")
                            || (self.get_slot(slot).await?.is_some()
                                && self.get_entry_at(entry_address).await?.is_none()))
                    {
                        let next_start = slot
                            .checked_add(1)
                            .ok_or_else(|| SdkError::Validation("slot space exhausted".into()))?;
                        slot = self.find_next_empty_slot_from(next_start).await?;
                        continue;
                    }
                    return Err(SdkError::TxRefused(reason));
                }
                Err(e) => return Err(SdkError::Wallet(format!("{e:#}"))),
            };

            let (_, block_id) = wallet
                .poll_transaction(tx_hash)
                .await
                .map_err(|e| SdkError::Wallet(format!("polling tx {tx_hash}: {e:#}")))?;

            let receipt = self.wait_for_receipt(tx_hash).await?;
            if !receipt.success {
                if attempt == 0
                    && self.get_slot(slot).await?.is_some()
                    && self.get_entry_at(entry_address).await?.is_none()
                {
                    let next_start = slot
                        .checked_add(1)
                        .ok_or_else(|| SdkError::Validation("slot space exhausted".into()))?;
                    slot = self.find_next_empty_slot_from(next_start).await?;
                    continue;
                }
                return Err(SdkError::TxReverted {
                    tx_hash: tx_hash.to_string(),
                    block_id,
                    reason: "transaction reverted on block inclusion".into(),
                });
            }

            return Ok(RegisterReceipt {
                tx_hash,
                block_id,
                entry_address,
                slot,
                kind,
                ts,
                retried_slot_race: attempt > 0,
            });
        }

        Err(SdkError::TxRefused(
            "slot remained occupied after retry".into(),
        ))
    }

    /// Updates an existing registry entry authored by `signer`.
    pub async fn update(
        &self,
        wallet: &LezWallet,
        program_id: AccountId,
        signer: AccountId,
        fee_payer: Option<AccountId>,
        fields: Fields,
    ) -> Result<UpdateReceipt> {
        fields.validate()?;
        let entry_address = entry_pda_for(self.registry_id(), program_id, signer);
        let ts = self.current_timestamp_ms().await?;
        let mentions = build_update_mentions(self.registry_id(), program_id, signer);
        let payload = encode_update(program_id, ts, fields)?;

        let tx_hash = match wallet
            .send_pub_tx_paid_by(mentions, 0, payload, fee_payer)
            .await
        {
            Ok(h) => h,
            Err(ExecutionFailureKind::SimulatedRevert(reason)) => {
                return Err(SdkError::TxRefused(reason));
            }
            Err(e) => return Err(SdkError::Wallet(format!("{e:#}"))),
        };

        let (_, block_id) = wallet
            .poll_transaction(tx_hash)
            .await
            .map_err(|e| SdkError::Wallet(format!("polling tx {tx_hash}: {e:#}")))?;

        let receipt = self.wait_for_receipt(tx_hash).await?;
        if !receipt.success {
            return Err(SdkError::TxReverted {
                tx_hash: tx_hash.to_string(),
                block_id,
                reason: "transaction reverted on block inclusion".into(),
            });
        }

        Ok(UpdateReceipt {
            tx_hash,
            block_id,
            entry_address,
            ts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use registry_core::{limits::MAX_NAME, BuildConfig};

    fn valid_fields() -> Fields {
        Fields {
            name: "demo".into(),
            version: "0.1.0".into(),
            author_name: "alice".into(),
            description: "desc".into(),
            tags: vec!["tag".into()],
            idl_cid: "cid1".into(),
            idl_sha256: [1; 32],
            code_cid: "cid2".into(),
            source_url: String::new(),
            commit: "abc".into(),
            build: BuildConfig {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "guest/Cargo.toml".into(),
                bin_name: "demo".into(),
            },
            claimed_image_id: [2; 32],
        }
    }

    #[test]
    fn mentions_match_deployer_and_third_party_pdas() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let user = AccountId::new([2; 32]);

        let dep = build_register_mentions(reg, prog, prog, 3, true);
        assert_eq!(dep.len(), 3);
        assert!(dep[0].authorizes);
        assert_eq!(
            dep[1].identity,
            AccountIdentity::PublicNoSign(dep_pda(&reg, &prog))
        );
        assert_eq!(
            dep[2].identity,
            AccountIdentity::PublicNoSign(slot_pda(&reg, 3))
        );

        let tp = build_register_mentions(reg, prog, user, 4, true);
        assert_eq!(
            tp[1].identity,
            AccountIdentity::PublicNoSign(tp_pda(&reg, &prog, &user))
        );
        assert_eq!(
            tp[2].identity,
            AccountIdentity::PublicNoSign(slot_pda(&reg, 4))
        );

        let upd = build_update_mentions(reg, prog, user);
        assert_eq!(upd.len(), 2);
        assert!(upd[0].authorizes);
        assert_eq!(
            upd[1].identity,
            AccountIdentity::PublicNoSign(tp_pda(&reg, &prog, &user))
        );
    }

    #[test]
    fn encode_validates_fields_before_serializing() {
        let prog = AccountId::new([1; 32]);
        let mut f = valid_fields();
        f.name = "x".repeat(MAX_NAME + 1);
        assert!(matches!(
            encode_register(prog, 0, 1000, f.clone()),
            Err(SdkError::Validation(_))
        ));
        assert!(matches!(
            encode_update(prog, 1000, f),
            Err(SdkError::Validation(_))
        ));
    }
}
