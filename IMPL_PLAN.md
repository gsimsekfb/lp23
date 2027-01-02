# LP-0023 LEZ Program Registry — Implementation Plan

> Spec: [LP-0023 - LEZ Program Registry [OPEN] - Logos.md](./LP-0023%20-%20LEZ%20Program%20Registry%20%5BOPEN%5D%20-%20Logos.md)
> Guiding rule: **simple and minimal**. Build only what a success criterion asks for; anything else waits until after MVP.

---

## 0. Research summary (what the stack looks like today, Dec 2026)

| Topic | Finding | Impact on design |
|---|---|---|
| LEZ version | `logos-execution-zone` tags up to **v0.4.1**. v0.4 uses an **actor model**: an actor is `(account, program)`. Each account holds one state blob per program. A handler can only read/write **its own actor's** state. | Every registry record is the state of one actor. Cross-actor work goes through `SyncMessage`. |
| SPEL | `logos-co/spel` v0.8.x is now **client tooling only** (`generate-idl`, `deploy`, `send`, `inspect`, `program-info --verify`, `program-id`, `pda`). The `#[lez_program]` macros are retired. Programs are written against `lee_core` (`actor_entrypoint!`). IDL format is **v2**, generated from a `*_core` crate. | Program = plain `lee_core` guest + `registry_core` crate. IDL is made with `spel generate-idl`. Deploy with `spel deploy`. |
| Program identity | Program ID = **program-loader header account** (not the ImageID). The loader only creates a header when the **header account signs** (`CreateHeader` checks `is_authorized()`). Header state `{image_id, first_segment, immutable}` is public and readable through `getAccountView((program, loader))`. | **Deployer = holder of the header key.** A deployer entry is one whose root call is signed by the program ID account. Clients read the true ImageID from chain. |
| Authorization | `input.is_authorized() && input.from.is_none()` means "the owner started this." PDAs: `AccountId::for_public_pda(program, seed)`. Only the owning program can grant a PDA seed. `from_own_program()` authenticates internal hops. | 2-hop pattern: signer's own registry actor → entry PDA (seed grant). |
| Time | The clock is readable only through a reply round-trip. A **validity window** (`Response::timestamp_window(a..b)`) is cheaper and needs no reply. | Client passes `registered_at_ms` (read from the clock account). Program stores it and sets window `[ts, ts+10min)`. Result: timestamps are chain-enforced. |
| Reads | No "list accounts by program" RPC. Reads use `getAccount` / `getAccountView` on the sequencer or indexer. | Enumeration needs on-chain **slot PDAs**. Lookup is a deterministic address read, with no indexer. |
| Limits | No cap on actor state size, but cycles grow with bytes (cycle_bench: 4 KiB write ≈ 41k cycles, 64 KiB ≈ 549k). Tx gas cap is 10M cycles. | Keep entries small (bounded strings, about 1 KiB max). Never keep a growing list in one actor. |
| Reproducible builds | Guests are built with `cargo risczero build` in Docker. The ImageID depends on the **pinned `RISC0_DOCKER_CONTAINER_TAG`** (e.g. `r0.1.91.1`), the manifest path and `CARGO_TARGET_DIR`. `spel program-info --verify <bin>` compares a local build with the chain. | Build config = `{docker_tag, workspace-relative manifest path, bin name}`. Verify = rebuild + compare ImageID with the on-chain header. |
| Logos Core module | Use `logos-module-builder` `mkLogosModule` with the `universal` interface (C++ impl class). Pattern from `lez-programs/modules/token`: Rust `*_ffi` cdylib + C++ module that depends on `lez_core` (v0.8.1, wallet + `send_generic_public_transaction`, `get_account_public`). | Module = thin C++ over a Rust `registry_ffi`. Signing and reads reuse `lez_core`. IDL bytes come through `storage_module`. |
| Logos Storage | `storage_module` (v3.2.0): `uploadInit/Chunk/Finalize` → CID, `downloadChunks`, `exists`. Standalone node is `logos-storage-nim` (REST API). | IDL and source tarball stored by CID. The CLI and SDK talk to a local storage node's REST API. The module uses `storage_module`. |
| Catalog | Fork `logos-modules-release-base`, add the module as a submodule, run "Release all modules". Publish the `logos-repo.json` URL. | Small, mechanical task. |
| Prior art | Two public LP-0023 attempts target **v0.2.5/v0.3** (instruction model), not v0.4. Both independently landed on the same model: header key = deployer, deterministic entry PDAs, and count + slot enumeration. | Confirms the approach. We target v0.4 actors natively. |

> [!NOTE]
> **Stage 0 findings (verified Dec 2026):**
> - **Toolchain:** Rust `1.98.1`, `cargo-risczero` `3.1.0`, `RISC0_DOCKER_CONTAINER_TAG=r0.1.91.1`, LEZ `v0.4.1`, `spel` `v0.8.1`, Docker `29.1.3` (Nix deferred to Stage 4).
> - **SPEL on v0.4 actors:** `spel generate-idl`, `deploy`, `send`, `inspect`, `program-info --verify`, `program-id`, and `pda` all work on LEZ v0.4 actor programs (only `spel-client-gen` is parked). Note: `spel deploy` / `spel send` take raw 32-byte base58 account IDs (not wallet labels), and `Vec<u8>` CLI args are comma-separated bytes. `wallet` initializes non-interactively when `LEE_WALLET_PASSWORD=""`.
> - **Reproducible Docker build:** Uncached rebuild of the spike guest from a clean copy produced identical `ImageID` (`9067b13b...`) and `sha256` (`4be64f5c...`), matching `spel program-info --verify` on chain.
> - **2-hop PDA & timestamps:** `SyncMessage::with_pda_seeds([seed])` admits the public PDA and sets `input.is_authorized() == true`. Duplicate PDA writes fail in simulation (exit `2`). `Timestamp` is `u64` Unix epoch **milliseconds**; an expired `try_timestamp_window(ts..ts+600_000)` reverted on block inclusion (exit `2`).
> - **Spike cycle counts (`SessionInfo::cycles()`):** Hop 1 (`WritePda`) = `13,585` cycles (1 seg), Hop 2 (`Store`) = `12,075` cycles (1 seg), total `25,660` (matches localnet execution gas).
> - **Logos Storage (`logosstorage/logos-storage-nim:latest`, rev `8f4d970`):** Standalone Docker start needs `storage --api-bindaddr=0.0.0.0 --api-port=8080 --nat=extip:127.0.0.1` (`--api-*` flags are hidden in `conf.nim`). Verified `POST /api/storage/v1/data`, `GET /api/storage/v1/data`, `GET /api/storage/v1/data/{cid}`, and `GET /api/storage/v1/data/{cid}/network/stream` byte-for-byte. Upstream marks REST as test/debug/upload while Logos Core modules use `storage_module` — matching our `StorageClient` trait + `storage_module` split.
> - **Testnet 0.4 & faucet:** `https://testnet.lez.logos.co` (zone `52a0e231...`) passed LEZ `v0.4.1` `wallet check-health` at block `18710`. `lez-faucet` `claimd` (`https://rog-devbox.tail957e2.ts.net:8443/healthz`) is reachable (`sequencer: "ok"`) but currently reports `hot_balance: "0"` — use localnet for development and check faucet funding before Stage 6.
> - **Stage 1 findings (verified Dec 2026):** `risc0-zkvm` must be pinned to `=3.1.0` in both `program` and `guest` to match `r0vm 3.1.0` and `lez v0.4.1`. Using `AccountId` + a single `RegistryState` enum + flat external `Message` variants (with `Internal` separate and unmarked) makes `spel send` and `spel inspect` work out of the box without JSON escaping or `--type`. Built guest `ImageID`: `f91b7e10d1f26767dc171fcf04a2429eef8c41bc6d921bc673aee906a35798ec`, `sha256`: `f2ba37cba155d6d27391bbda4737306ea5b055b02e4bd9894ebee7fafb7ab343`. Measured `Register` = `29,625 + 38,841 + 14,610 = 83,076` cycles (`1` seg/hop); `Update` = `28,674 + 33,680 = 62,354` cycles (`1` seg/hop).
> - **Stage 2 findings (verified Dec 2026):** Added `lez-registry-sdk` (`crates/sdk/`) to the workspace with zero changes to `programs/registry/*` or `idl/registry.json`. All `32` unit tests (`15` SDK + `17` Stage 1), `clippy -p lez-registry-sdk --all-targets --no-deps`, `cargo fmt -p lez-registry-sdk -- --check`, and `localnet` integration tests (`localnet_full_lifecycle` + `localnet_verify_docker_rebuild`) passed against fresh standalone LEZ `v0.4.1` + `logos-storage-nim` REST. `cargo risczero build` (v3.1.0) runs `cargo +risc0 fetch --locked` followed by `cargo +risc0 build --release --locked` inside `risczero/risc0-guest-builder:<tag>` and does not expose `--network=none` (network is used to fetch `Cargo.lock`-pinned dependencies); `verify()` pins `RISC0_DOCKER_CONTAINER_TAG` and `CARGO_BUILD_JOBS=4` and checks `ImageID` strictly against the on-chain program-loader header. Note: standalone `sequencer_service` uses an in-memory `MockBedrockActor`, so localnet runs/tests should spin up a fresh temporary `sequencer_home` via `sequencer_service setup --create-channel`.
> - **Stage 3 findings (verified Dec 2026):** Added `lez-registry-cli` (`crates/cli/`, binary `lez-registry`) to the workspace with zero changes to `programs/registry/*` or `idl/registry.json`. All `42` workspace unit tests (`10` CLI + `15` SDK + `17` Stage 1), `clippy -p lez-registry-cli --all-targets --no-deps -- -D warnings`, `cargo fmt`, `./scripts/check-idl.sh`, and the live `cli_localnet_full_lifecycle` E2E test (against fresh standalone LEZ `v0.4.1`, `logos-storage-nim` REST, and pinned `r0.1.91.1` Docker rebuild matching `ImageID` `f91b7e10...`) passed. Opening the wallet via `WalletCore::from_env_with_client(rpc.inner().clone())` guarantees the wallet and SDK share the exact `--sequencer-url` / `LEZ_SEQUENCER_URL` override; `--deployer` with a non-deployer `--signer` submits an unsigned deployer tx so simulation reliably refuses it with exit code `2`.
> - **Stage 4 findings (verified Dec 2026):** Added `registry_ffi` (`crates/ffi/`, 11 `extern "C"` JSON-envelope symbols + `cbindgen` header `include/registry_ffi.h`) and `lez_registry_module` (`modules/registry_module/`, `type: "core"`, `interface: "universal"`, `deps: [lez_core]`, `optional_dependencies: [storage_module]`) plus root and module Nix flakes (`logos-module-builder/0.4.0`, `lez_core rev c4a403de...`, `storage_module v3.2.0`). Renamed `register` → `registerEntry` (C++ reserved keyword). Built with `cache.nix.logos.co/public` (`trusted-users = root gokha` in `/etc/nix/nix.conf`); note `path:../..` in `modules/registry_module/flake.nix` copies `target/` (19G) when run locally, so local builds use the root flake (`lez-registry/flake.nix`, git-tracked source) while CI release runs from a clean checkout without `target/`. Verified: `50/50` workspace Rust tests (`10` CLI + `15` SDK + `4` core + `8` FFI + `13` program), `registry_ffi` clippy (`-D warnings`) & fmt, `./scripts/check-idl.sh`, `.#lidl` (all 8 methods), `.#lez-registry-module-tests` (`8/8` C++ tests), `.#lez-registry-module-lgx-portable` (`4.7M` `.lgx` containing `assets/lidl/*.lidl`, `manifest.json` v0.7.0, and `variants/linux-amd64/*.so`), and live `logoscore 0.2.2` smoke test against standalone localnet (`programInfo`, `list`, `search`, `resolve` returning metadata + header + graceful `idl.status: "unavailable"` when `storage_module` is absent).
> - **Stage 5 findings (verified Dec 2026):** Added self-contained `tests/e2e/` (`lez-registry-e2e`), `scripts/localnet-sequencer.json`, `scripts/localnet.sh`, `scripts/demo.sh`, repo-root `.github/workflows/ci.yml` (4 jobs: `rust-checks`, `idl-check`, `guest-build-and-e2e`, `module-nix`), `idl/registry.image-id`, `.dockerignore`, `LICENSE-MIT`, `LICENSE-APACHE`, `docs/CYCLES.md`, `docs/DESIGN.md`, `docs/SDK.md`, and `README.md`. Fixed workspace `fmt` & `clippy -D warnings` (added `#[allow(clippy::large_enum_variant)]` on `RegistryState`, removed 3 redundant `#[must_use]` on `Response`-returning handlers), updated `scripts/build-guest.sh` (portable sha256 + `--check`), added `localnetJsonFilter` to `flake.nix` for Crane, and updated `crates/sdk/src/verify.rs` test to read `idl/registry.image-id`. Formatting/clippy shifted the reproducible `ImageID` from `f91b7e10...` to `4f56d70e93512e73a8361999b8e20d9f020330f356fd13c714ef34f01ebe26c0` (`sha256`: `8126a92dd5b2ae50d685a40caad71d4ac9e76ebbc4615564994dd6ae23456ead`; `idl/registry.json` unchanged). Measured zkVM cycles (`1` seg/hop, 10M tx gas cap): `SlotState` `33` B; `Register` deployer typical (`381` B) = `83,076` (`0.83%`), third-party typical = `91,468` (`0.91%`), deployer max-fields (`1,686` B) = `115,029` (`1.15%`); `Update` deployer typical = `62,354` (`0.62%`), third-party typical = `66,549` (`0.67%`), deployer max-fields = `105,374` (`1.05%`). Live standalone `FeeReceipt`s: `REGISTER_DEPLOYER` (`gas_exec=85,375`, `gas_stor=1,257`, `fee_base=693,056`, `refund=170,752`), `REGISTER_THIRD_PARTY` (`gas_exec=93,939`, `gas_stor=1,293`, `fee_base=761,856`, `refund=187,880`), `UPDATE_DEPLOYER` (`gas_exec=65,585`, `gas_stor=1,194`, `fee_base=534,232`, `refund=131,176`). Verified: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --no-deps -j 4 -- -D warnings`, `51/51` workspace Rust tests, `./scripts/check-idl.sh`, CI YAML parse, `e2e_full_lifecycle` (with ephemeral `logos-storage-nim`), `./scripts/demo.sh --skip-build` (full flow including Docker `verify` match), and `.#lez-registry-module-tests`.
> - **Review Batch 1 (on-chain program, verified Dec 2026):** Hardened `registry_core` (`trim().is_empty()` for required fields, full-max `entry_size_small` test), `registry_program` (monotonic `ts >= entry.updated_at_ms` in `Internal::Apply`, removed duplicate `fields.validate()` in Hop 2, added 13 host unit/negative tests, `#[ignore]`d `measure_cycles_register_and_update`), `registry-guest` (`license = "MIT OR Apache-2.0"`), `docs/DESIGN.md`, and `.github/workflows/ci.yml` (removed `--skip` workaround, added `--ignored` on cycle job). Rebuilt `registry.bin`: new `ImageID` = `be9fbfd3b9726602e84cfd7c13784934f530bd97015277ebd41625115b05d46b` (`sha256`: `d4770d6d3a79f991650adc37b0aa9422b1cdb047dadce1e7be083e345a3785f4`; `idl/registry.json` unchanged). Updated cycles (`1` seg/hop): `Register` deployer typical = `83,402` (`0.83%`), third-party typical = `91,794` (`0.92%`), deployer max-fields = `115,602` (`1.16%`); `Update` deployer typical = `62,430` (`0.62%`), third-party typical = `66,625` (`0.67%`), deployer max-fields = `105,670` (`1.06%`).
> - **Review Batch 2 (Rust SDK, verified Dec 2026):** Hardened `storage.rs` (strict `validate_cid` rejecting traversal/injection/control chars, `reqwest::Url::path_segments_mut`, `MAX_IDL_BYTES`/`MAX_SOURCE_ARCHIVE_BYTES` streaming `download_bounded`, `publish_source` accepts `impl AsRef<Path>`, `.kill_on_drop(true)`), `verify.rs` (tar-bomb caps + hardlink rejection, `https://`-only git fallback + 40-hex commit + disabled `file`/`ext`/symlinks/submodules + `GIT_TERMINAL_PROMPT=0` + canonicalized manifest check, `.kill_on_drop(true)`, cross-platform `VerifiedStore::default_path_from`, `#[ignore]`d guest ImageID check without silent skip), `client.rs` (`ResolvedEntry` separating third-party from `deployer_entry`, bounded IDL fetch, overflow-safe `slot_batch`), `search.rs` (exact Unicode case-insensitive tag match), `tx.rs` (`open_wallet_with_client`, `LEZ_SEQUENCER_URL`-aware `open_wallet_from_env`, `wait_for_receipt`, duplicate-entry-safe slot retry), `rpc.rs` (clock-sync doc note), `examples/resolve.rs` (`LEZ_STORAGE_DIR`), `docs/SDK.md`, CLI `CliStorage::download_bounded` + `print_resolved_entry`, `localnet.rs` (`SimulatedRevert` assertion), and `.github/workflows/ci.yml`. Verified `78/78` non-ignored workspace tests + ignored SDK ImageID check + `cargo clippy -D warnings` + `resolve` example check.
> - **Review Batch 3 (Rust FFI & C++ Logos Core module, verified Dec 2026):** Moved `crates/ffi/build.rs` output to `OUT_DIR` (added `Cargo.toml` rerun trigger and `committed_header_matches_generated_header` test), added `pub(crate) MAX_IDL_BYTES` (4 MiB) checks and Unicode/exact tag matching in `crates/ffi/src/api.rs`, expanded `crates/ffi/src/ffi.rs` to test all 11 C-ABI symbols + invalid UTF-8/JSON + `catch_unwind`. Added `"concurrency": "multi"` to `modules/registry_module/metadata.json`, hardened `StorageSessionTracker` (`DownloadHandle` leader/follower fan-out, `rebindDownload`, 6 MiB base64 cap, `cancelAll`), removed dead `actorStateHex`, extracted pure C++ `RegistryService` (`configure` + persisted `config.json`, `wallet_not_ready` check, `networkFingerprint = sequencerAddr`, O(1) `resolve` + `localVerification`, separate `thirdPartyEntries`, 4s init / 8.5s total / 2s cancel IDL budget, pre-upload validation + chunked upload + `uploadCancel` on finalize error + `update` `idlJson` override, slot-race re-read retry with overflow guard, strict JSON/UTF-8 handling, corrupt-state error propagation, `invalid_hash` preservation), and wired `SubHandle` cleanup in `aboutToUnload()` and `~RegistryModuleImpl()`. Updated `flake.nix` (`ffiHeaderFilter`, `idlJsonFilter`, `doCheck = true`, `mockCLibs = []`), `modules/registry_module/flake.nix`, `tests/CMakeLists.txt`, and `docs/SDK.md`. Verified: `cargo fmt`, `cargo clippy -D warnings`, `81/81` non-ignored Rust workspace tests, `11/11` `registry_ffi` tests in Nix, `17/17` C++ module tests against real `libregistry_ffi.so`, and `.#lez-registry-module` + `.#lez-registry-module-lidl` (all 10 methods emitted).
> - **Review Batch 4 (CLI, scripts, E2E, CI & docs, verified Dec 2026):** Fixed `CliStorage::from_cli` precedence so explicit `--storage-url` overrides `LEZ_STORAGE_DIR` (and conflicts with explicit `--storage-dir`), added `CliError::UnexpectedAcceptance` (exit `1`) + `verify_unauthorised_tx_reverted` so unauthorized `--deployer` txs can never falsely exit `2`, added `conflicts_with = "idl"` on `--idl-sha256` and reset stale `idl_sha256` on `update --idl-cid`, moved CLI auth/key/field validation ahead of storage uploads, rejected private labels in `resolve_account_arg`, tightened `stats --verified` to match `(entry_author, entry_kind)` and require non-empty `build.*` in `has_source_claim`, fixed UTF-8-safe slicing in `print_verified_list`, and re-exported `HashType` from `lez-registry-sdk`. Hardened `localnet.sh` (`ERR`/`INT`/`TERM` trap, `$DIR/storage_dir` cleanup, `docker run` stderr logging, explicit `unset` in `env.sh`), `demo.sh` (`env -u LEZ_STORAGE_DIR` + dynamic source snapshot), `crates/cli/tests/localnet.rs`, `tests/e2e/tests/e2e.rs` (`WalletCore::new_update_chain_with_client` replacing `std::env::set_var`, `SimulatedRevert` assertions, duplicate-entry rejection, slot-race retry, CLI unauthorized update refusal, `LOGOS_STORAGE_IMAGE` override, dynamic source snapshot), `.github/workflows/ci.yml` (`LEZ_E2E_STORAGE: docker`), `README.md`, `architecture.md`, and `impl_stages.md`. Verified: `cargo fmt`, `bash -n`, `cargo clippy -D warnings`, `83/83` non-ignored Rust workspace tests, `e2e_full_lifecycle` with ephemeral `logos-storage-nim` (`233.31s`; `REGISTER_DEPLOYER gas_exec=85,701`, `REGISTER_THIRD_PARTY gas_exec=94,189`, `UPDATE_DEPLOYER gas_exec=65,661`), and `./scripts/demo.sh --skip-build --skip-verify --no-storage` (`DEMO PASSED`).

---

## 1. Design decisions (required by spec, "Design Choices Left to the Submitter")

### 1.1 On-chain layout (minimal)

All addresses can be derived on the client. No indexer is needed for lookup or enumeration.

| Actor | Address | State |
|---|---|---|
| Deployer entry | `pda(REG, H("dep" ‖ program_id))` | `Entry` |
| Third-party entry | `pda(REG, H("tp" ‖ program_id ‖ author))` | `Entry` |
| Slot *n* | `pda(REG, H("slot" ‖ n))` | `RegistryState::Slot(SlotState { entry_address: AccountId })` (33 B) |

`Entry` (Borsh, wrapped in `RegistryState::Entry(Entry)`, all strings length-capped, target ≤ ~1 KiB):
`program_id: AccountId, author: AccountId, kind: Kind(Deployer|ThirdParty), fields: Fields { name≤64, version≤32, author_name≤64, description≤280, tags≤5×24, idl_cid≤128, idl_sha256: Hash32, code_cid≤128, source_url≤200 (optional git), commit≤64, build: BuildConfig { docker_tag≤128, manifest_path≤128, bin_name≤128 }, claimed_image_id: Hash32 }, registered_at_ms, updated_at_ms, slot`.

### 1.2 Messages (external `Message` enum + separate `Internal` enum, both append-only)

| Message | Root actor (signed) | Effect |
|---|---|---|
| `Register{program_id, slot, ts, <flat fields>}` | `(signer, REG)` | Hop 1 checks `is_authorized && from==None`. If `signer == program_id`, kind = **Deployer**, else **ThirdParty**. Hop 1 sends `Internal::Create{entry}` to the entry PDA (`SyncMessage::with_pda_seeds`), which must be empty. That hop sends `Internal::SetSlot{entry_address}` to slot PDA `slot`, which must be empty. `try_timestamp_window(ts..ts+TS_WINDOW_MS)` (`600_000` ms). |
| `Update{program_id, ts, <flat fields>}` | `(signer, REG)` | Sends `Internal::Apply{ts, fields}` to the same entry PDA, which checks `from == (author, REG)`. |
| *(post-MVP)* `TransferAuthorship` | both parties sign | Optional in spec, so it is skipped for MVP. |

- **Unauthorised deployer entry is impossible by construction:** a deployer entry can only be written by a root call on `(program_id, REG)`, and that needs the header key's signature. The demo sends `Register` to `(P, REG)` without P's key and gets "Refused in simulation" or a revert.
- **Clients tell entry kinds apart without trust:** an entry at the `"dep"` PDA for P can only have been created by P's key. The SDK also checks that P has a loader header (shown as "not a deployed program" otherwise). Header programs owned by a PDA (factory or multisig deploys) are out of scope and documented.
- **Slots without a counter:** the client picks the first empty slot. The program only checks that the slot is empty. Races revert and the client retries. Enumeration reads slots 0..first-empty. Griefing a far slot only hides the griefer's own entry until honest registrations reach it.

### 1.3 What lives where
- **On-chain:** metadata, pointers (CIDs), hashes, commit, build config, timestamps. No content.
- **Logos Storage:** the IDL JSON (`idl_cid`, integrity checked with `idl_sha256`) and a **source tarball** (`git archive <commit>`, `code_cid`).
- **Source hosting = both.** The Storage tarball is the canonical code pointer, so there is no liveness dependency on GitHub. An optional `source_url` plus `commit` is kept for humans and for a fallback rebuild.

### 1.4 Source verification
- `lez-registry verify <program_id>` fetches the source (Storage CID, falling back to git+commit). It then runs `cargo risczero build` inside the pinned `docker_tag` container using `--locked` (`Cargo.lock`), computes the ImageID, and compares it with the **on-chain header `image_id`** (not with `claimed_image_id`). A match writes `~/.config/lez-registry/verified.json` keyed by `(program_id, image_id)`, so a later upgrade invalidates it automatically.
- Mutable programs are flagged ("verified for current code; program is upgradeable").
- The `build.rs` provenance attack (Accretion) is limited by rebuilding from the exact tarball inside the pinned container with `Cargo.lock`-locked dependencies (`cargo risczero build` v3.1.0 runs `cargo fetch --locked` and does not expose `--network=none`). The remaining risk is documented.

### 1.5 Trusted-signer overlay
- **MVP: none.** Verification is local only. This keeps the system free of centralised trust roots.
- **Post-MVP (optional):** on-chain attestations plus a **user-editable** trusted list in local config.

### 1.6 Discovery and search
- Lookup = 1 address read. List = read slots, then entries (batched). Search by name, author or tag happens client-side over the list, with a local cache keyed by slot count. This is enough for hundreds or thousands of entries. A self-hostable indexer only comes post-MVP, if scale demands it.

---

## 2. Repository layout (single repo, MIT + Apache-2.0)

```
lez-registry/
  spel.toml                    # SPEL project manifest (program address, IDL, binary, core path)
  programs/registry/core/      # registry_core: Message, Internal, RegistryState, Entry, SlotState, Fields, limits, PDA seeds/helpers, errors
  programs/registry/program/   # registry_program: lee_core handle_raw/handle_message/handle_internal + host unit & zkVM cycle tests
  programs/registry/guest/     # registry-guest (standalone workspace, rust-version = "1.88", excluded from root): actor_entrypoint!
  crates/sdk/                  # Rust SDK: addresses, read/list/search, IDL fetch, tx builders, verify
  crates/cli/                  # `lez-registry` binary (uses sdk + LEZ wallet crate, pinned v0.4.1)
  crates/ffi/                  # registry_ffi C ABI (cbindgen) for the module
  modules/registry_module/     # mkLogosModule, universal C++ module (deps: lez_core, storage_module)
  idl/registry.json            # spel generate-idl output (committed)
  scripts/                     # build-registry-program.sh (pinned docker), demo.sh, deploy.sh, localnet.sh
  tests/e2e/                   # against standalone sequencer
  docs/  DESIGN.md CYCLES.md SDK.md
  DEPLOYMENTS.md README.md LICENSE-MIT LICENSE-APACHE
```

---

## 3. MVP stages

### Stage 0: Spikes and environment (≈3–4 days)
- [x] 0.1 Install toolchain: Rust (`1.98.1`), `rzup`/`cargo-risczero` (`3.1.0`), Docker (`29.1.3`), `spel` (`v0.8.1`), LEZ `wallet` & standalone `sequencer_service` (**v0.4.1**). *(Nix deferred to Stage 4.)*
- [x] 0.2 Start localnet and wallet: run the local standalone sequencer (`sequencer_service setup && start` at `http://127.0.0.1:3040`) and a wallet (`LEE_WALLET_HOME_DIR=~/lp23-deps/localnet/wallet_home`) with funded genesis accounts (`acct1`, `acct2`).
- [x] 0.3 Hello-world/spike actor guest: built with pinned `RISC0_DOCKER_CONTAINER_TAG=r0.1.91.1`, deployed with `spel deploy`, tested `spel send` and `spel inspect`. Confirmed uncached clean-copy rebuild matches `ImageID` and `sha256` and passes `spel program-info --verify`.
- [x] 0.4 2-hop PDA and timestamp spike: spiked **2-hop PDA write** (`with_pda_seeds`) and `try_timestamp_window`, confirmed duplicate PDA & expired window refusals (exit `2`), and measured cycles (`13,585` + `12,075` = `25,660` cycles, 1 seg each).
- [x] 0.5 Local Logos Storage spike: ran local `logosstorage/logos-storage-nim:latest` container and verified REST `POST /api/storage/v1/data`, `GET /api/storage/v1/data/{cid}`, and `GET /api/storage/v1/data/{cid}/network/stream` byte-for-byte.
- [x] 0.6 Check testnet and faucet: confirmed `https://testnet.lez.logos.co` passes LEZ `v0.4.1` `wallet check-health` and checked `logos-co/lez-faucet` `claimd` status (`hot_balance: "0"`).
- [x] 0.7 Review spec and update plan: re-read the spec and updated this plan with Stage 0 findings.

**Done when:** a toy program deploys, writes a PDA via 2 hops on localnet, and a rebuild reproduces its ImageID. ✅

**Manual test:** `spel program-info <addr> --verify target/guest/riscv32im-risc0-zkvm-elf/docker/spike_stage0.bin` prints a match. ✅

### Stage 1: Registry program (≈1 week)
- [x] 1.1 `registry_core` (`lez-registry/programs/registry/core/`): `Hash32`, `AccountId`, `Kind`, `BuildConfig`, `Fields`, `Entry`, `SlotState`, `RegistryState`, flat external `Message` + `Internal`, limits + `Fields::validate`, seed/PDA helpers (`dep_seed`/`dep_pda`, `tp_seed`/`tp_pda`, `slot_seed`/`slot_pda`), `Error`, and 4 passing host unit tests.
- [x] 1.2 Program and guest crates: `programs/registry/program/` (`handle_raw` routing external `Message` vs `Internal` hops; `SyncMessage::with_pda_seeds` and `try_timestamp_window` for `Register`, `Update`, `Create`, `SetSlot`, `Apply`; auth & `Fields::validate` checks) + `programs/registry/guest/` (`actor_entrypoint!(raw ...)` with `risc0-zkvm = "=3.1.0"`) + `spel.toml` + `.cargo/config.toml` (`jobs = 4`).
- [x] 1.3 Tests: 13 passing tests in `registry_program` (12 host unit tests covering deployer vs third-party 3-hop flows, unauthorised deployer, non-root call, duplicate entry, occupied slot, oversize fields, author update, non-author/nonexistent/oversize update, internal-message rejection + `measure_cycles_register_and_update` zkVM executor cycle test: `Register` `83,076` cycles, `Update` `62,354` cycles).
- [x] 1.4 Generate IDL and drift check: added optional `spel-attrs` (`idl` feature) markers (`#[message]` on `Message`, `#[state]` on `RegistryState`), verified `cargo check -p registry_core --features idl -j 4`, generated `idl/registry.json` (`spel generate-idl`), and added `scripts/check-idl.sh` drift check.
- [x] 1.5 Reproducible guest build script: added `scripts/build-guest.sh` (`RISC0_DOCKER_CONTAINER_TAG=r0.1.91.1`, `CARGO_TARGET_DIR=target/guest`); verified byte-for-byte reproducible clean-copy rebuild (`ImageID` `f91b7e10...`, `sha256` `f2ba37cb...`).

**Done when:** all unit tests pass (`17/17`) and the guest builds reproducibly (`diff -s` identical). ✅

**Manual test:** deployed to standalone localnet, verified `spel program-info --verify`, `spel send` (`register` deployer, unauthorised refusal exit `2`, `register` third-party, author `update`), and `spel inspect` on entry/slot PDAs. ✅

### Stage 2: SDK (Rust) (≈1 week)
- [x] 2.1 On-chain reads: address derivation and RPC reads (`getAccountView`) for entries, slots and the loader header (ImageID, immutable).
- [x] 2.2 Program resolution: `resolve(program_id) -> {deployer_entry?, header, idl: Available(json) | Unavailable(reason)}`. **Graceful degradation:** a missing CID, a fetch error, a hash mismatch or a parse failure gives `Unavailable` and the metadata still returns.
- [x] 2.3 Discovery and search: `list()` (slot scan + batch read), `search(name|author|tag)`, and `third_party_entries(program_id)` (filter of the list).
- [x] 2.4 Storage client trait: `LogosStorageRest` (default) plus `LocalDir` (tests only). `publish_idl` and `publish_source(commit)` return CID and sha256.
- [x] 2.5 Tx builders: `register(...)`, `update(...)`. The builder fills the access list (root, entry PDA, slot PDA), picks the first empty slot, reads clock → `ts`, and retries once on a slot race.
- [x] 2.6 `verify(program_id)`: fetch source → pinned docker build (`--locked`) → ImageID → compare with the header → write the local verified store.
- [x] 2.7 No telemetry: the only network targets are the configured sequencer and storage node (plus `source_url` only during explicit `verify` git fallback; to be stated in the README).

**Done when:** SDK integration tests pass against localnet. ✅

**Manual test:** `cargo run -p lez-registry-sdk --example resolve -- <program_id>` prints metadata, and IDL "unavailable" when the storage node is stopped. ✅

### Stage 3: CLI (≈3–4 days)
Implemented the `lez-registry` CLI (`lez-registry/crates/cli/`) on top of `lez-registry-sdk` and LEZ `wallet` v0.4.1, providing `register`, `update`, `get`, `list`, `search`, `verify`, `verified`, and `stats --by-month --verified` commands with env-based configuration, `--json` output, and standardized exit codes (`0`/`1`/`2`).
- [x] 3.1 Register command: `lez-registry register --program <id> --name … --version … --idl idl.json --source . --commit <sha> --build-tag r0.1.91.1 --manifest … --bin … [--signer <acct>] --fee-payer <acct>`. Uploads the IDL and source tarball, then submits.
- [x] 3.2 Query, update, verify, and stats commands: `update`, `get <program_id>`, `list`, `search <q> [--author]`, `verify <program_id>`, `verified` (show local marks), `stats --by-month` (adoption evidence).
- [x] 3.3 CLI ergonomics and config: clear exit codes (0 ok / 2 refused or no-op / 1 error), `--json` output, and config via env (`LEE_WALLET_HOME_DIR`, `LEZ_SEQUENCER_URL`, `LOGOS_STORAGE_URL`).

**Done when:** every success-criterion verb works from the CLI on localnet. ✅

**Manual test:** the full "register → get → update → search → verify" flow by hand. Then try `register` with `--signer` ≠ program header using deployer mode and confirm it is refused. ✅
```bash
cd /home/gokha/lp23/lez-registry
export LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id>
export LEZ_SEQUENCER_URL=http://127.0.0.1:3040
export LOGOS_STORAGE_URL=http://127.0.0.1:8080
export LEE_WALLET_HOME_DIR=~/lp23-deps/localnet/wallet_home
export LEE_WALLET_PASSWORD=""

cargo run -p lez-registry-cli -j 4 -- register --program "$LEZ_REGISTRY_PROGRAM_ID" --name lez-registry --version 0.1.0 --idl idl/registry.json --source . --build-tag r0.1.91.1 --manifest programs/registry/guest/Cargo.toml --bin registry --fee-payer acct1
cargo run -p lez-registry-cli -j 4 -- register --program "$LEZ_REGISTRY_PROGRAM_ID" --deployer --signer acct2 --fee-payer acct1 --name spoof --version 9.9.9   # expect exit 2
cargo run -p lez-registry-cli -j 4 -- get "$LEZ_REGISTRY_PROGRAM_ID"
cargo run -p lez-registry-cli -j 4 -- get "$LEZ_REGISTRY_PROGRAM_ID" --storage-url http://127.0.0.1:1   # expect exit 0, IDL unavailable
cargo run -p lez-registry-cli -j 4 -- update --program "$LEZ_REGISTRY_PROGRAM_ID" --version 0.1.1 --fee-payer acct1
cargo run -p lez-registry-cli -j 4 -- search lez-registry
cargo run -p lez-registry-cli -j 4 -- verify "$LEZ_REGISTRY_PROGRAM_ID" --jobs 4
cargo run -p lez-registry-cli -j 4 -- verified
cargo run -p lez-registry-cli -j 4 -- stats --by-month --verified
```

### Stage 4: Logos Core module + catalog (≈1 week)
Implemented the `registry_ffi` C ABI library (`lez-registry/crates/ffi/`) and the `lez_registry_module` Logos Core module (`lez-registry/modules/registry_module/`) with Nix packaging, exposing `programInfo`, `resolve`, `getEntry`, `list`, `search`, `fetchIdl`, `registerEntry`, and `update` on top of `lez_core` and optional `storage_module` with graceful IDL degradation.
- [x] 4.1 `crates/ffi` (`registry_ffi`): encode messages, decode entries/slots/headers/clock, derive addresses, parse/validate IDL, client-side search. `cbindgen` header (`include/registry_ffi.h`, 11 C ABI symbols).
- [x] 4.2 Logos Core module: `modules/registry_module` (`type: core`, `interface: universal`, `dependencies: [lez_core]`, `optional_dependencies: [storage_module]`). API (every method returns JSON `{status, error, …}`): `programInfo`, `resolve`, `getEntry`, `list`, `search`, `fetchIdl`, `registerEntry` (avoids C++ `register` keyword), `update`.
- [x] 4.3 Test and package module: module tests (`tests.mockCLibs = [ "registry_ffi" ]`, `8/8` passing) and `nix build .#lez-registry-module-lgx-portable` (`4.7M` portable `.lgx` verified on Linux; macOS leg runs via catalog CI).
- [ ] 4.4 Publish to module catalog: fork `logos-modules-release-base`, add the module, release, and record the `logos-repo.json` URL. Install via `lgpd`/package-manager UI.

**Done when:** the module installs from our catalog into Basecamp/`logoscore` and `resolve` works against testnet.

**Manual test:** `logoscore … call lez_registry_module resolve <program_id>`. *(Localnet `logoscore` flow verified; catalog install + testnet 0.4 pending 4.4 / Stage 6.)*
```bash
cd /home/gokha/lp23/lez-registry
nix build --accept-flake-config --cores 4 --max-jobs 1 --no-link --print-out-paths .#lez-registry-module-tests
nix build --accept-flake-config --cores 4 --max-jobs 1 --no-link --print-out-paths .#lez-registry-module-lgx-portable

# Against a running localnet sequencer (with lez_core + lez_registry_module staged in $MODS, each with metadata.json + manifest.json):
LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id> logoscore --config-dir /tmp/lc_cfg -m "$MODS" --persistence-path /tmp/lc_data daemon &
logoscore --config-dir /tmp/lc_cfg load-module lez_core
logoscore --config-dir /tmp/lc_cfg load-module lez_registry_module
logoscore --config-dir /tmp/lc_cfg call lez_core open "$WAL_HOME/wallet_config.json" "$WAL_HOME/storage.json" "" true
logoscore --config-dir /tmp/lc_cfg call lez_registry_module programInfo
logoscore --config-dir /tmp/lc_cfg call lez_registry_module list
logoscore --config-dir /tmp/lc_cfg call lez_registry_module search "lez-registry" "" ""
logoscore --config-dir /tmp/lc_cfg call lez_registry_module resolve <deployed_registry_id>   # expects status: ok, idl.status: unavailable without storage_module
logoscore --config-dir /tmp/lc_cfg stop
```

### Stage 5: Tests, CI, cycles, docs (≈4–5 days)
Added self-contained standalone E2E tests (`lez-registry/tests/e2e/`), localnet and evaluator demo scripts (`lez-registry/scripts/localnet.sh`, `lez-registry/scripts/demo.sh`), GitHub Actions CI (`.github/workflows/ci.yml`), pinned ImageID checking (`idl/registry.image-id`), expanded cycle benchmarks and live fee receipts (`docs/CYCLES.md`), design and SDK documentation (`docs/DESIGN.md`, `docs/SDK.md`, `README.md`), and dual MIT/Apache-2.0 licenses.
- [x] 5.1 `tests/e2e`: start the standalone sequencer and a storage node (or `LocalDir` if a storage node cannot run in CI; document it), deploy the registry, self-register, and run the full lifecycle including the unauthorised-deployer rejection and the IDL-unavailable path.
- [x] 5.2 GitHub Actions: fmt/clippy, unit tests, IDL drift check, reproducible guest build (ImageID equals the committed one), e2e, module nix build. Green on `main`. *(Workflow added at `.github/workflows/ci.yml` and all jobs verified locally on Linux; green run on `main` pending push.)*
- [x] 5.3 `docs/CYCLES.md`: cycle counts for `Register` (deployer and third-party) and `Update`, using the cycle_bench method (`SessionInfo::cycles()` per transition), plus fee from receipts.
- [x] 5.4 README: setup, deployed program ID, CLI walkthrough, module walkthrough, disclosed network deps, design decisions (§1). `docs/SDK.md`: **worked example of program ID → metadata + IDL**.
- [x] 5.5 `scripts/demo.sh`: works from a clean clone without changes (evaluators run it).

**Done when:** CI is green and `demo.sh` passes on a fresh Linux VM and a Mac. *(Local Linux verification & `demo.sh` passed; CI green on `main` & macOS run pending push/macOS test.)*

**Manual test:** run the workspace checks, standalone E2E suite, evaluator demo, and Nix module tests.
```bash
cd /home/gokha/lp23/lez-registry
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --no-deps -j 4 -- -D warnings
cargo test --workspace -j 4
./scripts/check-idl.sh
./scripts/build-registry-program.sh --check
cargo build -p lez-registry-cli -j 4 && cargo test -p lez-registry-e2e -j 4 -- --ignored --nocapture
./scripts/demo.sh --skip-build
nix build --accept-flake-config --cores 4 --max-jobs 1 --no-link --print-out-paths .#lez-registry-module-tests
```

### Stage 6: Testnet 0.4 launch = MVP release (≈2–3 days)
- [ ] 6.1 Deploy to testnet 0.4: deploy the registry to testnet 0.4 (decide on immutable vs upgradeable; recommend **upgradeable until submission, then `spel finalize`**). Record it in `DEPLOYMENTS.md`.
- [ ] 6.2 Self-register: **Register the registry in itself** (deployer entry, IDL + source on Storage, verified build).
- [ ] 6.3 Release and announce MVP: tag `v0.1.0`, publish the catalog release, and announce it. **Start the 2-month adoption clock as early as possible.**

**MVP exit criteria:** every Functionality, Usability, Reliability, Performance and Supportability box in the spec is checked, except the adoption metrics.

---

## 4. Post-MVP stages

### Stage 7: Adoption tooling (make registering and integrating very easy) (≈1–2 weeks, overlaps Stage 8)
- [ ] 7.1 `lez-registry init-entry`: reads `spel.toml` and git, prefills fields, prints the exact register command.
- [ ] 7.2 Reusable **GitHub Action** `lez-registry-action`: on release, build reproducibly, upload the IDL and source, then register or update. Optional, opt-in.
- [ ] 7.3 **Starter UI module template** (`ui_qml`): calls `lez_registry_module.resolve` and renders name, author, verified state and IDL messages. Lets third parties integrate in under an hour.
- [ ] 7.4 Reference "Registry Browser" UI module: ours; it does not count toward the 5, but serves as a demo and for screenshots.
- [ ] 7.5 Onboard public example programs: help register the public example programs (lez-programs token/amm/ata, whisper-wall, multisig, RLN, payment-streams) by sending **PRs to their authors** so they register them themselves (third-party authorship counts).

### Stage 8: Adoption campaign and evidence (≥ 2 months, starts right after Stage 6)
- [ ] 8.1 Monthly targets: **≥ 10 new registrations each month**, aiming for 50 entries from ≥ 20 independent authors and **≥ 20 with verified source**. Track with `lez-registry stats --by-month --verified`.
- [ ] 8.2 Integrations: approach wallet (LP-0021/0022 teams), explorer and dev-tool builders. Provide the template and pairing help. Target **5 independent UI modules** with real commit histories.
- [ ] 8.3 Community: Discord dev channel posts, X threads with screenshots, office hours. Collect **20 Discord + 20 X testimonials**, including macOS users.
- [ ] 8.4 Evidence log in `docs/ADOPTION.md`: entry list per month, verified subset, integration repo links, testimonial links.

### Stage 9: Optional hardening (only if time or feedback calls for it)
- [ ] 9.1 Authorship transfer: `TransferAuthorship` (both parties sign) for third-party entries.
- [ ] 9.2 Attestations and trusted verifiers: `Attest{entry, image_id, verdict}` plus a **user-configurable** trusted-verifier list, inspectable and overridable.
- [ ] 9.3 Additional platform builds: Windows and Android module builds (recommended platforms).
- [ ] 9.4 Optional self-hostable indexer/cache: only if list scans get slow.
- [ ] 9.5 Registry events: `getEvents` for live-updating UIs.

### Stage 10: Submission
- [ ] 10.1 Submission package: FURPS self-assessment (solution template `LP-0000.md`), evidence links, deployed program ID, IDL, `logos-repo.json` URL.
- [ ] 10.2 Dry-run the evaluator flow: clean clone → `demo.sh`. Rebuild 3 random verified entries.
- [ ] 10.3 Submit: max 3 submissions, at most 1 per week.

---

## 5. Timeline (rough)

| Weeks | Stage |
|---|---|
| 1 | 0 Spikes |
| 2–3 | 1 Program, 2 SDK |
| 4 | 3 CLI, 4 Module (start) |
| 5 | 4 Module (finish), 5 CI/docs |
| 6 | 6 Testnet launch (**MVP**) |
| 6 → 14+ | 7 Tooling, 8 Adoption (≥ 2 full months), 9 as needed |
| ~15 | 10 Submit |

---

## 6. Risks and mitigations

| Risk | Mitigation |
|---|---|
| Testnet 0.4 endpoint or faucet not available yet | Build on localnet with v0.4.1. Deploy script is ready to run once the endpoint is confirmed (Stage 0.6). |
| ImageID not reproducible across machines | Pin docker tag, toolchain and `CARGO_TARGET_DIR`. CI rebuild check (Stage 1.5/5.2). |
| LEZ/SPEL API churn (v0.4.x) | Pin `v0.4.1` everywhere. Keep `registry_core` thin. Spec allows a follow-up prize for breaking changes. |
| Slot race under concurrent registrations | Simulation catches most. SDK retries with the next slot. |
| Storage node unreachable | IDL shown as "unavailable", metadata still displayed (spec Reliability). |
| Adoption is the real bottleneck (5 apps, 20 authors, 2 months) | Launch the MVP early (week 6). Invest in Stage 7 tooling. Use PRs to existing program authors. |

---

## 7. Spec coverage checklist

| Criterion | Where |
|---|---|
| On-chain registry, LEZ program, published IDL (SPEL) | Stage 1 (`spel generate-idl`) |
| Register with name/version/author/description/IDL ptr/code ptr/timestamp, no centralised indexer | §1.1–1.2, Stage 1–2 |
| Deployer vs third-party, unauthorised attempt rejected in demo | §1.2, Stage 1.3, 5.1, 5.5 |
| Update only by author; transfer optional | Stage 1.2; transfer → 9.1 |
| IDL on Logos Storage | Stage 2.4 |
| Discovery: by ID, enumerate, search name/author | §1.6, Stage 2.3, 3.2 |
| Source pointer + commit + build config; local verify | §1.4, Stage 2.6, 3.2 |
| Testnet 0.4 end-to-end | Stage 6 |
| SDK + CLI | Stage 2, 3 |
| Graceful IDL degradation | Stage 2.2 |
| No mandatory third-party services; no analytics | Stage 2.7 |
| Cycle counts for register/update | Stage 5.3 |
| Module via `mkLogosModule`, catalog release | Stage 4 |
| Registry registered in itself | Stage 6.2 |
| E2E vs real sequencer in CI, green | Stage 5.1–5.2 |
| README + SDK worked example | Stage 5.4 |
| Adoption metrics | Stage 7–8 |
