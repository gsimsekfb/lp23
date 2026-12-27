//! Sequencer RPC client trait, HTTP implementation, and on-chain header/clock readers.

use async_trait::async_trait;
use clock_core::ClockAccountData;
use common::{block::TransactionReceipt, HashType};
use lee_core::{
    account::{AccountId, Actor},
    program::{ProgramHeader, PROGRAM_LOADER_ACCOUNT_ID},
};
use program_loader_core::LoaderActorState as _;
use registry_core::{limits::TS_WINDOW_MS, Hash32};
use sequencer_service_rpc::{RpcClient as _, SequencerClient, SequencerClientBuilder};
use serde::{Deserialize, Serialize};

use crate::{
    address::{hash32_to_hex, program_id_to_hash32},
    error::{Result, SdkError},
};

/// Minimal sequencer read interface needed by the registry SDK.
#[async_trait]
pub trait SequencerRpc: Send + Sync {
    /// Returns the raw actor state bytes for `(account, program)`, or `None` if the account
    /// does not exist or holds no state under `program`.
    async fn get_actor_state(&self, actor: Actor) -> Result<Option<Vec<u8>>>;

    /// Returns the transaction receipt if the transaction is included in a block.
    async fn get_transaction_receipt(
        &self,
        tx_hash: HashType,
    ) -> Result<Option<TransactionReceipt>>;

    /// Performs a health check against the sequencer.
    async fn check_health(&self) -> Result<()>;
}

/// JSON-RPC client targeting a LEZ sequencer node.
#[derive(Clone, Debug)]
pub struct SequencerHttpClient {
    url: String,
    client: SequencerClient,
}

impl SequencerHttpClient {
    /// Connects to a LEZ sequencer JSON-RPC endpoint (e.g. `http://127.0.0.1:3040`).
    pub fn new(url: &str) -> Result<Self> {
        let client = SequencerClientBuilder::default()
            .build(url)
            .map_err(|e| SdkError::Rpc(format!("invalid sequencer URL '{url}': {e}")))?;
        Ok(Self {
            url: url.to_owned(),
            client,
        })
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    #[must_use]
    pub fn inner(&self) -> &SequencerClient {
        &self.client
    }
}

#[async_trait]
impl SequencerRpc for SequencerHttpClient {
    async fn get_actor_state(&self, actor: Actor) -> Result<Option<Vec<u8>>> {
        let account = self
            .client
            .get_account_view(actor)
            .await
            .map_err(|e| SdkError::Rpc(format!("getAccountView({}): {e}", actor.account_id)))?;
        Ok(account.and_then(|acc| {
            let state = acc.data.actor_state(actor.program_account_id);
            if state.is_empty() {
                None
            } else {
                Some(state.to_vec())
            }
        }))
    }

    async fn get_transaction_receipt(
        &self,
        tx_hash: HashType,
    ) -> Result<Option<TransactionReceipt>> {
        self.client
            .get_transaction_receipt(tx_hash)
            .await
            .map_err(|e| SdkError::Rpc(format!("getTransactionReceipt({tx_hash}): {e}")))
    }

    async fn check_health(&self) -> Result<()> {
        self.client
            .check_health()
            .await
            .map_err(|e| SdkError::Rpc(format!("checkHealth: {e}")))
    }
}

/// On-chain program-loader header for a deployed LEZ program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramHeaderInfo {
    pub image_id: Hash32,
    pub image_id_hex: String,
    pub first_segment: AccountId,
    pub immutable: bool,
}

/// Reads and decodes the program-loader header at `(program_id, PROGRAM_LOADER_ACCOUNT_ID)`.
pub async fn read_program_header<R: SequencerRpc + ?Sized>(
    rpc: &R,
    program_id: AccountId,
) -> Result<Option<ProgramHeaderInfo>> {
    let Some(bytes) = rpc
        .get_actor_state(Actor::new(program_id, PROGRAM_LOADER_ACCOUNT_ID))
        .await?
    else {
        return Ok(None);
    };
    let header = ProgramHeader::from_loader_actor_state(&bytes).ok_or_else(|| {
        SdkError::Decode(format!(
            "program-loader state for {program_id} is not a valid ProgramHeader"
        ))
    })?;
    let image_id = program_id_to_hash32(&header.image_id);
    Ok(Some(ProgramHeaderInfo {
        image_id,
        image_id_hex: hash32_to_hex(&image_id),
        first_segment: header.program_first_segment,
        immutable: header.immutable,
    }))
}

/// Reads the on-chain clock actor (`clock_core::clock_actor()`).
pub async fn read_clock<R: SequencerRpc + ?Sized>(rpc: &R) -> Result<Option<ClockAccountData>> {
    let Some(bytes) = rpc.get_actor_state(clock_core::clock_actor()).await? else {
        return Ok(None);
    };
    let data = borsh::from_slice::<ClockAccountData>(&bytes)
        .map_err(|e| SdkError::Decode(format!("clock state decode failed: {e}")))?;
    Ok(Some(data))
}

/// Computes a safe timestamp `ts` (Unix epoch ms) for a registry transaction whose
/// on-chain validity window is `[ts, ts + TS_WINDOW_MS)`.
///
/// The block's wall-clock timestamp at inclusion must satisfy `ts <= block_ts < ts + TS_WINDOW_MS`.
/// On an active chain where the clock is fresh (`now_ms - clock_ts < TS_WINDOW_MS / 2`), we use
/// `clock_ts` directly; on genesis (`clock_ts == 0`) or idle localnets (where no blocks have been
/// produced recently), we use `now_ms.saturating_sub(30_000).max(clock_ts)` so the next block's
/// wall-clock timestamp lands comfortably inside the 10-minute window.
///
/// Assumes the client machine's local wall clock is synchronized within `TS_WINDOW_MS / 2`
/// (5 minutes) of the sequencer's clock on active chains.
#[must_use]
pub fn recommended_timestamp_ms(clock: Option<ClockAccountData>, now_ms: u64) -> u64 {
    let clock_ts = clock.map_or(0, |c| c.timestamp);
    if clock_ts > 0 && now_ms.saturating_sub(clock_ts) < TS_WINDOW_MS / 2 {
        clock_ts
    } else {
        now_ms.saturating_sub(30_000).max(clock_ts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommended_ts_handles_fresh_idle_and_genesis_clocks() {
        let now = 1_700_000_000_000;

        // Fresh clock (15s behind wall clock): returns clock_ts.
        let fresh = ClockAccountData {
            block_id: 10,
            timestamp: now - 15_000,
        };
        assert_eq!(recommended_timestamp_ms(Some(fresh), now), now - 15_000);

        // Genesis clock (0): uses now - 30s.
        let genesis = ClockAccountData {
            block_id: 1,
            timestamp: 0,
        };
        assert_eq!(recommended_timestamp_ms(Some(genesis), now), now - 30_000);
        assert_eq!(recommended_timestamp_ms(None, now), now - 30_000);

        // Idle chain (clock is 20 minutes stale): uses now - 30s.
        let idle = ClockAccountData {
            block_id: 5,
            timestamp: now - 20 * 60 * 1000,
        };
        assert_eq!(recommended_timestamp_ms(Some(idle), now), now - 30_000);

        // Clock slightly ahead of local wall clock: never moves backwards past clock_ts.
        let ahead = ClockAccountData {
            block_id: 11,
            timestamp: now + 5_000,
        };
        assert_eq!(recommended_timestamp_ms(Some(ahead), now), now + 5_000);
    }
}
