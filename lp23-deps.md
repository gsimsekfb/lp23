# `~/lp23-deps` Subfolders

- `lez` — **Logos Execution Zone (LEZ) blockchain** (`v0.4.1` upstream clone): used to build the `wallet` and standalone `sequencer_service` binaries (symlinked into `~/.local/bin`).
- `spel` — **SPEL client toolchain for LEZ programs** (`v0.8.1` upstream clone): used to build the `spel` CLI binary for IDL generation, deployment, inspection, and sending messages (symlinked into `~/.local/bin`).
- `localnet` — **Local standalone LEZ network & wallet data**: runtime directory for the local sequencer (`sequencer_home`, `sequencer.log`) and test wallet (`wallet_home` with funded `acct1`/`acct2`).
- `spike-stage0` — **Stage 0 prototype LEZ actor program**: throwaway spike verifying reproducible Docker guest builds (`r0.1.91.1`), `spel deploy`/`send`/`inspect`, 2-hop PDA writes, `timestamp_window`, and cycle counts.
- `spike-stage0-rebuild` — **Clean rebuild copy of `spike-stage0`**: used to verify that an uncached Docker build reproduces the exact same `ImageID` and `sha256`.
