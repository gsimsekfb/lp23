# LEZ Program Registry — Design Decisions (LP-0023)

This document records the architecture, security invariants, and explicit design choices required by LP-0023.

## 1. On-chain Actor Model and PDA Layout

LEZ `v0.4.1` uses an **actor model**: an actor is `(account_id, program_account_id)`, each holding one state blob per program. A handler can read and write only its own actor state; cross-actor mutations travel through `SyncMessage`.

All registry addresses are deterministic PDAs (`AccountId::for_public_pda(registry_id, seed)`), so lookup and enumeration require **no centralized indexer**:

| Actor | Seed | Account Address | Stored State |
|---|---|---|---|
| Deployer entry | `SHA-256("dep" ‖ program_id)` | `dep_pda(REG, program_id)` | `RegistryState::Entry(Entry)` |
| Third-party entry | `SHA-256("tp" ‖ program_id ‖ author)` | `tp_pda(REG, program_id, author)` | `RegistryState::Entry(Entry)` |
| Enumeration slot `n` | `SHA-256("slot" ‖ n.to_le_bytes())` | `slot_pda(REG, n)` | `RegistryState::Slot(SlotState { entry_address })` (33 B) |

### Borsh State Schema

`RegistryState` is an append-only enum:

- `RegistryState::Entry(Entry)`
  - `program_id: AccountId` (32 B)
  - `author: AccountId` (32 B)
  - `kind: Kind` (`Deployer` | `ThirdParty`)
  - `fields: Fields`
  - `registered_at_ms: u64`
  - `updated_at_ms: u64`
  - `slot: u64`
- `RegistryState::Slot(SlotState)`
  - `entry_address: AccountId` (32 B)

### Field Length Limits (`programs/registry/core/src/limits.rs`)

| Field | Max Length | Required |
|---|---|---|
| `name` | 64 bytes | Yes |
| `version` | 32 bytes | Yes |
| `author_name` | 64 bytes | No |
| `description` | 280 bytes | No |
| `tags` | 5 tags × 24 bytes | No (non-empty each) |
| `idl_cid` | 128 bytes | No |
| `idl_sha256` | 32 bytes (fixed) | No (`[0; 32]` disables check) |
| `code_cid` | 128 bytes | No |
| `source_url` | 200 bytes | No |
| `commit` | 64 bytes | No |
| `build.docker_tag` | 128 bytes | No |
| `build.manifest_path` | 128 bytes | No |
| `build.bin_name` | 128 bytes | No |
| `claimed_image_id` | 32 bytes (fixed) | No |

Required fields (`name`, `version`, and each element of `tags`) reject empty and whitespace-only strings (`trim().is_empty()`).

**Why other metadata/pointer fields are optional on-chain:** `description`, `idl_cid`, `code_cid`, `source_url`, `commit`, and `build.*` are intentionally permitted to be empty in on-chain validation to support third-party entries (which may not have full build/IDL metadata yet), incremental updates, and the `MissingCid` graceful-degradation state. Complete metadata, resolvable IDLs, and reproducible source claims are enforced at the client/verification level and in the LP-0023 adoption criteria.

## 2. Message Flows and Authorization Invariants

External messages (`Message` enum) and internal program hops (`Internal` enum) are strictly separated. `handle_raw` dispatches on `input.from_own_program()`.

### `Message::Register` (3 hops)

1. **Hop 1 — `(signer, REG)`**: requires `input.is_authorized() && input.from.is_none()`. Validates `Fields::validate()`. Sets `kind = Deployer` if `signer == program_id`, else `ThirdParty`. Attaches `try_timestamp_window(ts..ts + 600_000)`. Sends `Internal::Create { entry }` to the entry PDA via `SyncMessage::with_pda_seeds([entry_seed])`.
2. **Hop 2 — `(entry_pda, REG)`**: requires `from_own_program()`, `is_authorized()`, empty `pre_state`, `from == (entry.author, REG)`, matching `kind`/`author`/`program_id` invariant, and matching derived PDA address. Persists `RegistryState::Entry(entry)`. Sends `Internal::SetSlot { entry_address }` to `slot_pda(REG, entry.slot)` with `with_pda_seeds([slot_seed])`.
3. **Hop 3 — `(slot_pda, REG)`**: requires `from_own_program()`, `is_authorized()`, empty `pre_state`, and `from == (entry_address, REG)`. Persists `RegistryState::Slot(SlotState { entry_address })`.

### `Message::Update` (2 hops)

1. **Hop 1 — `(signer, REG)`**: requires `is_authorized() && from.is_none()`. Validates fields, derives the entry PDA (`dep_seed` if `signer == program_id`, else `tp_seed`), attaches `try_timestamp_window(ts..ts + 600_000)`, sends `Internal::Apply { ts, fields }`.
2. **Hop 2 — `(entry_pda, REG)`**: requires `from_own_program()`, `is_authorized()`, existing `RegistryState::Entry`, `from == (entry.author, REG)`, and monotonic `ts >= entry.updated_at_ms`. Preserves `program_id`, `author`, `kind`, `registered_at_ms`, and `slot`; replaces `fields` (already validated in Hop 1) and sets `updated_at_ms = ts`.

### Why Unauthorised Deployer Entries Are Impossible by Construction

In LEZ `v0.4.1`, a program's ID **is** its `program_loader` header account, and `CreateHeader` checks `is_authorized()` for that key. Thus the holder of the header key is the deployer.

- A `Kind::Deployer` entry can only be written at `dep_pda(REG, program_id)` by a root call on `(program_id, REG)`.
- That requires `program_id`'s cryptographic signature. Any third party attempting to spoof a deployer entry is rejected by simulation/execution.
- Clients distinguish deployer vs third-party entries purely from the on-chain PDA address without trusting any off-chain service.
- SDK clients also read the `program_loader` header `(program_id, PROGRAM_LOADER_ACCOUNT_ID)` and surface missing headers explicitly ("not a deployed program").

**Scope note:** programs deployed via factory/multisig contracts where the header account is a PDA (no standard signing key) are out of scope for MVP.

## 3. Chain-Enforced Timestamps

Reading the on-chain clock requires a reply round-trip. Instead, clients read the clock off-chain, pass `ts` (Unix epoch milliseconds), and the program enforces `Response::try_timestamp_window(ts..ts + TS_WINDOW_MS)` with `TS_WINDOW_MS = 600_000` (10 minutes). Transactions outside the valid window revert on block inclusion.

## 4. Indexer-Free Enumeration

Slots start at `0` with no global counter actor (avoiding write contention). Clients scan slots in batches (`SCAN_BATCH_SIZE = 16`) until the first empty slot:

- **Concurrent registration race:** the SDK picks the first empty slot; if a concurrent transaction claims it first, the simulation/receipt fails and the SDK retries once with the next empty slot.
- **Far-slot griefing:** claiming an arbitrary high slot only hides the griefer's own entry until honest registrations advance to that slot; it cannot break contiguous enumeration `0..first_empty`.

## 5. Graceful IDL Degradation

`RegistryClient::resolve` and `lez_registry_module.resolve` never fail solely because an IDL cannot be loaded. On-chain metadata and loader header status are always returned alongside `IdlStatus::Unavailable { reason }` covering all 6 failure modes:

1. `NoEntry` — no deployer entry registered
2. `MissingCid` — entry has empty `idl_cid`
3. `FetchFailed(String)` — storage node unreachable, stopped, or missing CID
4. `HashMismatch { expected, actual }` — fetched bytes do not match on-chain `idl_sha256`
5. `InvalidUtf8(String)` — fetched bytes are not valid UTF-8
6. `ParseFailed(String)` — JSON does not conform to SPEL v2 IDL schema

## 6. Spec Design Choices (Required Positions)

### 6.1 What lives on-chain vs off-chain?

- **On-chain:** metadata strings (strictly length-capped), CID pointers, SHA-256 hashes, optional git URL + commit, pinned build config (`docker_tag`, `manifest_path`, `bin_name`), `claimed_image_id`, timestamps, and enumeration slot.
- **Off-chain (Logos Storage):** the SPEL v2 IDL JSON (`idl_cid`, integrity-checked with `idl_sha256`) and the source tarball (`git archive <commit>`, `code_cid`).
- **Rationale:** LEZ cycle cost scales with state bytes (~41k cycles for 4 KiB write, ~549k for 64 KiB, 10M tx gas cap). Storing full IDLs or source code on-chain would be prohibitively expensive. Bounded metadata keeps every entry compact and well under 1% of the tx gas cap (see [CYCLES.md](CYCLES.md)).

### 6.2 How is verified source hosted?

- **Position: both** — the Logos Storage source tarball (`code_cid`) is the **canonical** source pointer; an optional `source_url` + `commit` is retained for human inspection and fallback rebuilds.
- **Rationale:** relying exclusively on a third-party forge (e.g. GitHub) introduces a liveness dependency — a deleted or renamed repository makes re-verification impossible. Mirroring the tarball on Logos Storage removes that single point of failure while preserving human-friendly forge links.
- **Threat model (`build.rs` provenance attack):** rebuilding locally runs inside the pinned `risczero/risc0-guest-builder:<docker_tag>` container with `Cargo.lock`-locked dependencies (`--locked`), and compares the rebuilt ImageID against the **on-chain loader header `image_id`** (never `claimed_image_id`). Verification marks in `~/.config/lez-registry/verified.json` are keyed by `(program_id, image_id)`, so any upgrade invalidates the previous mark automatically. Mutable programs are flagged as upgradeable. **Residual risk:** `cargo risczero build` v3.1.0 executes `cargo +risc0 fetch --locked` inside the container and does not expose `--network=none`, so network access still occurs to fetch lockfile-pinned crates.

### 6.3 Is there a trusted-signer overlay?

- **Position: none in MVP.** Verification is strictly local.
- **Rationale:** hardcoding third-party verifiers reintroduces a centralized trust root. Keeping MVP verification local ensures any user can independently confirm bytecode equivalence without trusting the registry author or any third party. An optional, user-inspectable and overridable attestation overlay is deferred to Stage 9.

## 7. Disclosed Network Dependencies & Telemetry

The registry, SDK, CLI, and Logos Core module send **no telemetry or analytics**. The only network endpoints contacted are:

1. The user-configured LEZ sequencer RPC (`LEZ_SEQUENCER_URL`).
2. The user-configured Logos Storage node (`LOGOS_STORAGE_URL`, or optional `storage_module` inside Logos Core).
3. Only during explicit local source verification (`verify`) when `code_cid` is absent/unreachable and git fallback is enabled (`--no-git-fallback` disables it): the entry's recorded `source_url`.
