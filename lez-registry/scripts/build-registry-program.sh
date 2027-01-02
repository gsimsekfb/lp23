#!/usr/bin/env bash

# Reproducibly builds the registry program (zkVM guest) binary in a pinned 
# Docker container and optionally checks its ImageID against idl/registry.image-id.

set -euo pipefail

CHECK=0
for arg in "$@"; do
  case "$arg" in
    --check) CHECK=1 ;;
    -h|--help)
      echo "Usage: $0 [--check]"
      echo "  --check  Verify rebuilt ImageID matches idl/registry.image-id"
      exit 0
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      exit 2
      ;;
  esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export RISC0_DOCKER_CONTAINER_TAG="${RISC0_DOCKER_CONTAINER_TAG:-r0.1.91.1}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target/guest}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

# `cargo risczero build` does not forward CARGO_BUILD_JOBS into the Docker build
# container; in-container parallelism is capped via `.cargo/config.toml` ([build] jobs = 4).
if [ ! -f "$ROOT/.cargo/config.toml" ]; then
  echo "ERROR: missing $ROOT/.cargo/config.toml (required to cap Docker build CPU usage)" >&2
  exit 1
fi

cargo risczero build --manifest-path programs/registry/guest/Cargo.toml

BIN="$CARGO_TARGET_DIR/riscv32im-risc0-zkvm-elf/docker/registry.bin"
echo "Built: $BIN"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$BIN"
else
  shasum -a 256 "$BIN"
fi

ACTUAL_ID="$(spel program-id "$BIN" --format hex)"
echo "ImageID: $ACTUAL_ID"

if [ "$CHECK" -eq 1 ]; then
  EXPECTED_FILE="$ROOT/idl/registry.image-id"
  if [ ! -f "$EXPECTED_FILE" ]; then
    echo "ERROR: missing expected ImageID file: $EXPECTED_FILE" >&2
    exit 1
  fi
  EXPECTED_ID="$(tr -d '[:space:]' < "$EXPECTED_FILE")"
  echo "Expected: $EXPECTED_ID"
  if [ "$ACTUAL_ID" != "$EXPECTED_ID" ]; then
    echo "ERROR: ImageID mismatch!" >&2
    exit 1
  fi
  echo "ImageID matches idl/registry.image-id"
fi
