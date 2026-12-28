# LEZ Program Registry (LP-0023)

An on-chain program registry for the Logos Execution Zone (LEZ `v0.4.1`), with a Rust SDK, CLI, and Logos Core universal module.

Developers register deployed LEZ programs with bounded metadata, a pointer to their SPEL v2 IDL on Logos Storage, and a canonical source tarball + build config so anyone can look up, search, and independently rebuild and verify bytecode locally.

## Deployed Program

| Network | Program ID | IDL | ImageID |
|---|---|---|---|
| Testnet 0.4 | *TBD — Stage 6 (see `DEPLOYMENTS.md`)* | [`idl/registry.json`](idl/registry.json) | `be9fbfd3b9726602e84cfd7c13784934f530bd97015277ebd41625115b05d46b` ([`idl/registry.image-id`](idl/registry.image-id)) |

## Repository Layout

```text
lez-registry/
  spel.toml                    # SPEL manifest (program binary, IDL, core crate)
  programs/registry/core/      # registry_core: state, messages, limits, PDA helpers
  programs/registry/program/   # registry_program: lee_core handler + host & zkVM cycle tests
  programs/registry/guest/     # registry-guest: standalone zkVM actor entrypoint
  crates/sdk/                  # lez-registry-sdk: resolve, list, search, storage, tx, verify
  crates/cli/                  # lez-registry CLI binary
  crates/ffi/                  # registry_ffi: C ABI cdylib + cbindgen header
  modules/registry_module/     # lez_registry_module: Logos Core universal C++ module
  idl/registry.json            # SPEL v2 IDL (drift-checked via scripts/check-idl.sh)
  idl/registry.image-id        # Expected reproducible Docker build ImageID
  scripts/                     # build-guest.sh, check-idl.sh, localnet.sh, demo.sh
  tests/e2e/                   # Self-contained E2E suite against standalone sequencer
  docs/                        # DESIGN.md, SDK.md, CYCLES.md
```

## Prerequisites

- Rust `1.98.1` (`rustfmt`, `clippy`)
- `cargo-risczero` `3.1.0` + Docker (for reproducible guest builds and local `verify`)
- LEZ `v0.4.1` binaries on `PATH`: `sequencer_service` (built with `--features standalone`) and `wallet`
- SPEL `v0.8.1` binary on `PATH`: `spel` (rev `2258072f167dbde78ce0d5566bcc5b06ed8b4675`)
- Optional: Docker image `logosstorage/logos-storage-nim:latest` (falls back to `LEZ_STORAGE_DIR` in local demo/E2E)
- Optional (for Logos Core module): Nix with flakes enabled and `logoscore`

## Quickstart: Evaluator Demo

From a clean checkout, run the self-contained demo script (boots a fresh standalone sequencer + Logos Storage, deploys `registry.bin`, self-registers as deployer, checks graceful IDL degradation, checks unauthorised deployer rejection, registers a third-party entry, updates, searches, runs local Docker verification, and prints stats):

```bash
cd lez-registry
./scripts/demo.sh
```

Useful flags:
- `--skip-build` — reuse an existing `target/guest/.../registry.bin` (still checks its ImageID against `idl/registry.image-id`).
- `--skip-verify` — skip the final Docker rebuild step for a fast smoke check.
- `--no-storage` — use `LEZ_STORAGE_DIR` instead of starting a Docker `logos-storage-nim` container.
- `--keep-tmp` — preserve the temporary localnet directory for inspection.

## CLI Walkthrough

Start a local standalone sequencer and Logos Storage node:

```bash
cd lez-registry
./scripts/localnet.sh start
source /tmp/lez-registry-localnet/env.sh
```

Build the guest (if not built yet), check the IDL, and deploy:

```bash
./scripts/build-guest.sh --check
./scripts/check-idl.sh
export LEZ_REGISTRY_PROGRAM_ID="$(spel deploy target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin --fee-payer "$LEZ_FEE_PAYER" --no-save | tail -n 1)"
spel program-info "$LEZ_REGISTRY_PROGRAM_ID" --verify target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin
```

Run the CLI lifecycle (`cargo build -p lez-registry-cli -j 4`):

```bash
CLI=./target/debug/lez-registry

# 1. Register deployer entry (uploads IDL + source tarball to Logos Storage)
"$CLI" register \
  --program "$LEZ_REGISTRY_PROGRAM_ID" \
  --name lez-registry \
  --version 0.1.0 \
  --author-name "Logos Core" \
  --description "Canonical LEZ Program Registry" \
  --tag registry,infra \
  --idl idl/registry.json \
  --source . \
  --build-tag r0.1.91.1 \
  --manifest programs/registry/guest/Cargo.toml \
  --bin registry \
  --fee-payer acct1

# 2. Unauthorised deployer spoof attempt -> refused (exit code 2)
"$CLI" register \
  --program "$LEZ_REGISTRY_PROGRAM_ID" \
  --deployer \
  --signer acct2 \
  --fee-payer acct1 \
  --name spoof \
  --version 9.9.9

# 3. Third-party entry (signed by acct2)
"$CLI" register \
  --program "$LEZ_REGISTRY_PROGRAM_ID" \
  --signer acct2 \
  --fee-payer acct1 \
  --name registry-mirror \
  --version 0.1.0 \
  --author-name "Community Reviewer" \
  --tag community

# 4. Resolve metadata + header + IDL
"$CLI" get "$LEZ_REGISTRY_PROGRAM_ID"

# 5. Graceful degradation when storage is unreachable (exit 0, IDL unavailable)
"$CLI" --storage-url http://127.0.0.1:1 get "$LEZ_REGISTRY_PROGRAM_ID"

# 6. Author-only update (preserves untouched fields, registered_at_ms, and slot)
"$CLI" update \
  --program "$LEZ_REGISTRY_PROGRAM_ID" \
  --version 0.1.1 \
  --description "Canonical LEZ Program Registry (updated)" \
  --fee-payer acct1

# 7. Discovery: list & client-side search
"$CLI" list
"$CLI" search lez-registry
"$CLI" search --author "Community Reviewer"

# 8. Local reproducible source verification & saved marks
"$CLI" verify "$LEZ_REGISTRY_PROGRAM_ID" --jobs 4
"$CLI" verified

# 9. Registry adoption stats
"$CLI" stats --by-month --verified
```

Stop the localnet when done:

```bash
./scripts/localnet.sh stop
```

## Logos Core Module Walkthrough

Build the unit tests and portable `.lgx` package via Nix (using `--cores 4 --max-jobs 1`):

```bash
cd lez-registry
nix build --accept-flake-config --cores 4 --max-jobs 1 --no-link --print-out-paths .#lez-registry-module-tests
nix build --accept-flake-config --cores 4 --max-jobs 1 --no-link --print-out-paths .#lez-registry-module-lgx-portable
```

Run inside `logoscore` against a running sequencer (with `lez_core` and `lez_registry_module` staged in `$MODS`):

```bash
LEZ_REGISTRY_PROGRAM_ID=<deployed_registry_id> \
  logoscore --config-dir /tmp/lc_cfg -m "$MODS" --persistence-path /tmp/lc_data daemon &
logoscore --config-dir /tmp/lc_cfg load-module lez_core
logoscore --config-dir /tmp/lc_cfg load-module lez_registry_module
logoscore --config-dir /tmp/lc_cfg call lez_core open "$LEE_WALLET_HOME_DIR/wallet_config.json" "$LEE_WALLET_HOME_DIR/storage.json" "" true
logoscore --config-dir /tmp/lc_cfg call lez_registry_module programInfo
logoscore --config-dir /tmp/lc_cfg call lez_registry_module list
logoscore --config-dir /tmp/lc_cfg call lez_registry_module search "lez-registry" "" ""
logoscore --config-dir /tmp/lc_cfg call lez_registry_module resolve "<deployed_registry_id>"
logoscore --config-dir /tmp/lc_cfg stop
```

When the optional `storage_module` is absent or stopped, `resolve` still returns `status: "ok"` with full on-chain metadata and `idl.status: "unavailable"`.

## Disclosed Network Dependencies

This repository sends **no telemetry or analytics**. The only network endpoints contacted are:

1. The user-configured LEZ sequencer RPC (`LEZ_SEQUENCER_URL`).
2. The user-configured Logos Storage node (`LOGOS_STORAGE_URL`, or optional `storage_module` inside Logos Core).
3. Only during explicit `verify` when `code_cid` is absent/unreachable and git fallback is enabled (`--no-git-fallback` disables it): the entry's recorded `source_url`.

## Design Decisions & Documentation

- **[docs/DESIGN.md](docs/DESIGN.md)** — actor/PDA layout, auth invariants, chain-enforced timestamps, slot enumeration, and explicit positions on the 3 spec design choices (on-chain vs off-chain, canonical Storage source hosting + `build.rs` threat model, no MVP trusted-signer overlay).
- **[docs/SDK.md](docs/SDK.md)** — worked Rust SDK example resolving a program ID to metadata, loader header, verification status, and SPEL v2 IDL, plus module API reference.
- **[docs/CYCLES.md](docs/CYCLES.md)** — zkVM cycle counts (`Register` deployer/third-party/max-fields, `Update` deployer/third-party/max-fields), Borsh state sizes, and live sequencer `FeeReceipt` measurements.

## Testing & CI

```bash
cd lez-registry
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --no-deps -j 4 -- -D warnings
cargo test --workspace -j 4                                # passes on a clean checkout (no Docker required)
./scripts/check-idl.sh
./scripts/build-guest.sh --check                           # required before E2E
cargo build -p lez-registry-cli -j 4 && cargo test -p lez-registry-e2e -j 4 -- --ignored --nocapture
```

GitHub Actions workflow: [`.github/workflows/ci.yml`](../.github/workflows/ci.yml).

## License

Dual-licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
