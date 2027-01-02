# LEZ Program Registry — Cycle Counts & Fees

This document records the zkVM execution cycle counts and live standalone-sequencer fee receipts for the LEZ Program Registry (`registry_program`).

## 1. Environment & Artifact

| Item | Value |
|---|---|
| LEZ version | `v0.4.1` |
| `risc0-zkvm` | `3.1.0` |
| `RISC0_DOCKER_CONTAINER_TAG` | `r0.1.91.1` |
| Committed `ImageID` ([`idl/registry.image-id`](../idl/registry.image-id)) | `be9fbfd3b9726602e84cfd7c13784934f530bd97015277ebd41625115b05d46b` |
| Binary `sha256` (`registry.bin`) | `d4770d6d3a79f991650adc37b0aa9422b1cdb047dadce1e7be083e345a3785f4` |
| LEZ transaction gas cap | `10,000,000` cycles |

> **Note:** The `ImageID` shifted from Stage 5's `4f56d70e...` after Batch 1 review fixes: enforcing `ts >= entry.updated_at_ms` in `Internal::Apply`, rejecting whitespace-only required strings (`trim().is_empty()`), removing duplicate `fields.validate()` in `Internal::Apply`, and adding `license = "MIT OR Apache-2.0"` to `programs/registry/guest/Cargo.toml`. `idl/registry.json` is unchanged.

## 2. Methodology

- **Executor cycles (`cycle_bench` method):** Each guest transition (`ReceiveInput`) is executed directly with `risc0_zkvm::default_executor().execute(env, &bin)` in `programs/registry/program/src/lib.rs` (`tests::measure_cycles_register_and_update`), recording `SessionInfo::cycles()` and `session.segments.len()` per hop.
- **Live fee receipts:** Each operation is also submitted against a fresh standalone LEZ `v0.4.1` sequencer in `tests/e2e/tests/e2e.rs` (`e2e_full_lifecycle`), recording `FeeReceipt` (`gas_exec`, `gas_stor`, `fee_base`, `tip`, `refund`) from `get_transaction_receipt`.

## 3. On-Chain State Sizes (Borsh)

| State Variant | Size |
|---|---|
| `RegistryState::Slot(SlotState)` | `33` bytes |
| `RegistryState::Entry(Entry)` — typical | `381` bytes |
| `RegistryState::Entry(Entry)` — all fields at max length | `1,686` bytes |

## 4. zkVM Execution Cycle Counts

Every hop fits in a single segment (`1 seg`). All operations stay well below ~1.2% of the 10M cycle transaction gas cap.

| Operation | Entry Size | Hop 1 (Root) | Hop 2 (Entry PDA) | Hop 3 (Slot PDA) | Total Cycles | Segments | % of 10M Cap |
|---|---:|---:|---:|---:|---:|---:|---:|
| `Register` (deployer, typical) | `381` B | `29,950` | `38,842` | `14,610` | **`83,402`** | 1 / 1 / 1 | `0.83%` |
| `Register` (third-party, typical) | `381` B | `34,148` | `43,036` | `14,610` | **`91,794`** | 1 / 1 / 1 | `0.92%` |
| `Register` (deployer, max-fields) | `1,686` B | `46,819` | `54,173` | `14,610` | **`115,602`** | 1 / 1 / 1 | `1.16%` |
| `Update` (deployer, typical) | `381` B | `28,999` | `33,431` | — | **`62,430`** | 1 / 1 | `0.62%` |
| `Update` (third-party, typical) | `381` B | `33,197` | `33,428` | — | **`66,625`** | 1 / 1 | `0.67%` |
| `Update` (deployer, max-fields) | `1,686` B | `45,889` | `59,781` | — | **`105,670`** | 1 / 1 | `1.06%` |

Third-party calls add ~4.2k cycles on Hop 1 (and Hop 2 for `Register`) because `tp_seed(program_id, author)` hashes an extra 32-byte `AccountId` compared to `dep_seed(program_id)`. Hop 3 (`SetSlot`) is constant at `14,610` cycles regardless of entry size.

## 5. Live Standalone Sequencer Fee Receipts

Measured during `e2e_full_lifecycle` against standalone LEZ `v0.4.1` with an ephemeral `logos-storage-nim` container:

| Transaction | `gas_exec` | `gas_stor` | `fee_base` | `tip` | `refund` |
|---|---:|---:|---:|---:|---:|
| `REGISTER_DEPLOYER` | `85,375` | `1,257` | `693,056` | `0` | `170,752` |
| `REGISTER_THIRD_PARTY` | `93,939` | `1,293` | `761,856` | `0` | `187,880` |
| `UPDATE_DEPLOYER` | `65,585` | `1,194` | `534,232` | `0` | `131,176` |

## 6. Reproducing Measurements

```bash
cd lez-registry

# 1. Verify guest binary matches committed ImageID
./scripts/build-registry-program.sh --check

# 2. Run zkVM executor cycle counts
cargo test -p registry_program measure_cycles_register_and_update -j 4 -- --ignored --nocapture

# 3. Run standalone E2E suite and print live FeeReceipts
cargo build -p lez-registry-cli -j 4
cargo test -p lez-registry-e2e -j 4 -- --ignored --nocapture
```
