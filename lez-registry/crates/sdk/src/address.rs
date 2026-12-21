//! Deterministic PDA derivation and ImageID / AccountId formatting helpers.

use std::str::FromStr;

use lee_core::{account::AccountId, program::ProgramId};
use registry_core::Hash32;

pub use registry_core::seeds::{dep_pda, dep_seed, slot_pda, slot_seed, tp_pda, tp_seed};

use crate::error::{Result, SdkError};

/// Helper for deriving registry PDA addresses against a deployed registry program ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryAddresses {
    pub registry_id: AccountId,
}

impl RegistryAddresses {
    #[must_use]
    pub const fn new(registry_id: AccountId) -> Self {
        Self { registry_id }
    }

    /// Deployer entry PDA for `program_id`: `pda(REG, H("dep" || program_id))`.
    #[must_use]
    pub fn deployer_entry(&self, program_id: &AccountId) -> AccountId {
        dep_pda(&self.registry_id, program_id)
    }

    /// Third-party entry PDA for `(program_id, author)`: `pda(REG, H("tp" || program_id || author))`.
    #[must_use]
    pub fn third_party_entry(&self, program_id: &AccountId, author: &AccountId) -> AccountId {
        tp_pda(&self.registry_id, program_id, author)
    }

    /// Enumeration slot PDA for slot `n`: `pda(REG, H("slot" || n.to_le_bytes()))`.
    #[must_use]
    pub fn slot(&self, n: u64) -> AccountId {
        slot_pda(&self.registry_id, n)
    }
}

/// Converts a RISC0 `ProgramId` (`[u32; 8]`) into 32 canonical little-endian bytes,
/// matching `spel program-id --format hex`.
#[must_use]
pub fn program_id_to_hash32(id: &ProgramId) -> Hash32 {
    let mut out = [0u8; 32];
    for (i, word) in id.iter().enumerate() {
        let start = i * 4;
        out[start..start + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// Encodes a 32-byte hash as lowercase 64-char hex.
#[must_use]
pub fn hash32_to_hex(hash: &Hash32) -> String {
    hex::encode(hash)
}

/// Parses a 64-char hex string (with optional `0x` prefix) into `Hash32`.
pub fn parse_hash32_hex(raw: &str) -> Result<Hash32> {
    let trimmed = raw.trim();
    let hex_str = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let bytes = hex::decode(hex_str)
        .map_err(|e| SdkError::Decode(format!("invalid hex hash '{raw}': {e}")))?;
    let arr: Hash32 = bytes.try_into().map_err(|v: Vec<u8>| {
        SdkError::Decode(format!(
            "expected 32 bytes in hex hash '{raw}', got {}",
            v.len()
        ))
    })?;
    Ok(arr)
}

/// Parses a base58 `AccountId` string.
pub fn parse_account_id(raw: &str) -> Result<AccountId> {
    AccountId::from_str(raw.trim())
        .map_err(|e| SdkError::Decode(format!("invalid account id '{raw}': {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_match_core_pda_helpers() {
        let reg = AccountId::new([9; 32]);
        let prog = AccountId::new([1; 32]);
        let author = AccountId::new([2; 32]);
        let addrs = RegistryAddresses::new(reg);

        assert_eq!(addrs.deployer_entry(&prog), dep_pda(&reg, &prog));
        assert_eq!(
            addrs.third_party_entry(&prog, &author),
            tp_pda(&reg, &prog, &author)
        );
        assert_eq!(addrs.slot(42), slot_pda(&reg, 42));
    }

    #[test]
    fn program_id_le_bytes_and_hex_roundtrip() {
        let pid: ProgramId = [
            u32::from_le_bytes([0xf9, 0x1b, 0x7e, 0x10]),
            u32::from_le_bytes([0xd1, 0xf2, 0x67, 0x67]),
            u32::from_le_bytes([0xdc, 0x17, 0x1f, 0xcf]),
            u32::from_le_bytes([0x04, 0xa2, 0x42, 0x9e]),
            u32::from_le_bytes([0xef, 0x8c, 0x41, 0xbc]),
            u32::from_le_bytes([0x6d, 0x92, 0x1b, 0xc6]),
            u32::from_le_bytes([0x73, 0xae, 0xe9, 0x06]),
            u32::from_le_bytes([0xa3, 0x57, 0x98, 0xec]),
        ];
        let h = program_id_to_hash32(&pid);
        let hex_str = hash32_to_hex(&h);
        assert_eq!(
            hex_str,
            "f91b7e10d1f26767dc171fcf04a2429eef8c41bc6d921bc673aee906a35798ec"
        );
        assert_eq!(parse_hash32_hex(&hex_str).unwrap(), h);
        assert_eq!(parse_hash32_hex(&format!("0x{hex_str}")).unwrap(), h);
    }

    #[test]
    fn parse_account_id_roundtrip() {
        let id = AccountId::new([7; 32]);
        let parsed = parse_account_id(&id.to_string()).unwrap();
        assert_eq!(parsed, id);
        assert!(parse_account_id("not-valid-base58!").is_err());
    }
}
