//! PDA seed and address helpers: seed = SHA-256(tag || data).

use lee_core::{account::AccountId, program::PdaSeed};
use sha2::{Digest, Sha256};

fn h(parts: &[&[u8]]) -> PdaSeed {
    let mut s = Sha256::new();
    for p in parts {
        s.update(p);
    }
    PdaSeed::new(s.finalize().into())
}

/// Deployer entry seed: one per program.
#[must_use]
pub fn dep_seed(program_id: &AccountId) -> PdaSeed {
    h(&[b"dep", program_id.as_ref()])
}

/// Third-party entry seed: one per `(program_id, author)`.
#[must_use]
pub fn tp_seed(program_id: &AccountId, author: &AccountId) -> PdaSeed {
    h(&[b"tp", program_id.as_ref(), author.as_ref()])
}

/// Enumeration slot `n` seed.
#[must_use]
pub fn slot_seed(n: u64) -> PdaSeed {
    h(&[b"slot", &n.to_le_bytes()])
}

/// Deployer entry PDA address.
#[must_use]
pub fn dep_pda(registry: &AccountId, program_id: &AccountId) -> AccountId {
    AccountId::for_public_pda(registry, &dep_seed(program_id))
}

/// Third-party entry PDA address.
#[must_use]
pub fn tp_pda(registry: &AccountId, program_id: &AccountId, author: &AccountId) -> AccountId {
    AccountId::for_public_pda(registry, &tp_seed(program_id, author))
}

/// Enumeration slot `n` PDA address.
#[must_use]
pub fn slot_pda(registry: &AccountId, n: u64) -> AccountId {
    AccountId::for_public_pda(registry, &slot_seed(n))
}
