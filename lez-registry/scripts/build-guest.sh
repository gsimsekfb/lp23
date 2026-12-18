#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export RISC0_DOCKER_CONTAINER_TAG="${RISC0_DOCKER_CONTAINER_TAG:-r0.1.91.1}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target/guest}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

cargo risczero build --manifest-path programs/registry/guest/Cargo.toml

BIN="$CARGO_TARGET_DIR/riscv32im-risc0-zkvm-elf/docker/registry.bin"
echo "Built: $BIN"
sha256sum "$BIN"
spel program-id "$BIN"
