#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

SKIP_BUILD=0
SKIP_VERIFY=0
NO_STORAGE=0
KEEP_TMP=0

usage() {
  cat <<'EOF'
Usage: demo.sh [options]

Runs an end-to-end evaluator demo on a fresh standalone localnet:
  1. Checks IDL drift (./scripts/check-idl.sh)
  2. Builds (or checks) registry.bin against idl/registry.image-id
  3. Builds lez-registry CLI
  4. Starts fresh standalone sequencer + Logos Storage (or LocalDir fallback)
  5. Deploys registry.bin and runs spel program-info --verify
  6. Self-registers the registry as Deployer (IDL + source tarball uploaded)
  7. Resolves via CLI and SDK example
  8. Verifies graceful degradation when storage is unreachable (exit 0, IDL unavailable)
  9. Verifies unauthorised deployer attempt is refused (exit 2)
 10. Registers a third-party entry (acct2)
 11. Updates the deployer entry (acct1)
 12. Lists and searches entries
 13. Runs local Docker source verification (lez-registry verify) and lists verified marks
 14. Prints registry stats (--by-month --verified)

Options:
  --skip-build   Reuse existing target/guest/.../registry.bin (still verifies ImageID)
  --skip-verify  Skip the final Docker source rebuild verification step
  --no-storage   Use LEZ_STORAGE_DIR instead of Docker Logos Storage
  --keep-tmp     Do not remove temporary directory on exit
  -h, --help     Show this help
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --skip-verify) SKIP_VERIFY=1; shift ;;
    --no-storage) NO_STORAGE=1; shift ;;
    --keep-tmp) KEEP_TMP=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || {
    echo "ERROR: required command '$1' not found in PATH" >&2
    exit 1
  }
}

require_cmd cargo
require_cmd git
require_cmd sequencer_service
require_cmd wallet
require_cmd spel

JOBS="${CARGO_BUILD_JOBS:-4}"
BIN="$ROOT/target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin"
EXPECTED_IMAGE_ID="$(tr -d '[:space:]' < "$ROOT/idl/registry.image-id")"
TMPDIR_DEMO="$(mktemp -d "${TMPDIR:-/tmp}/lez-registry-demo.XXXXXX")"

cleanup() {
  local rc=$?
  set +e
  if [ -f "$ROOT/scripts/localnet.sh" ] && [ -d "$TMPDIR_DEMO/localnet" ]; then
    "$ROOT/scripts/localnet.sh" stop --dir "$TMPDIR_DEMO/localnet" >/dev/null 2>&1 || true
  fi
  if [ "$KEEP_TMP" -eq 0 ]; then
    rm -rf "$TMPDIR_DEMO"
  else
    echo "Kept demo temp dir: $TMPDIR_DEMO"
  fi
  exit "$rc"
}
trap cleanup EXIT

pick_free_port() {
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
  else
    echo "$1"
  fi
}

step() {
  printf '\n=== %s ===\n' "$1"
}

step "1. Check IDL drift"
./scripts/check-idl.sh

step "2. Guest binary & ImageID check"
if [ "$SKIP_BUILD" -eq 0 ] || [ ! -f "$BIN" ]; then
  require_cmd cargo-risczero
  require_cmd docker
  CARGO_BUILD_JOBS="$JOBS" ./scripts/build-guest.sh --check
else
  ACTUAL_IMAGE_ID="$(spel program-id "$BIN" --format hex)"
  echo "Reusing $BIN"
  echo "ImageID:  $ACTUAL_IMAGE_ID"
  echo "Expected: $EXPECTED_IMAGE_ID"
  if [ "$ACTUAL_IMAGE_ID" != "$EXPECTED_IMAGE_ID" ]; then
    echo "ERROR: ImageID mismatch! Run ./scripts/build-guest.sh to rebuild." >&2
    exit 1
  fi
fi

step "3. Build lez-registry CLI"
cargo build -p lez-registry-cli -j "$JOBS"
CLI="$ROOT/target/debug/lez-registry"

step "4. Start standalone localnet"
RPC_PORT="$(pick_free_port 13040)"
METRICS_PORT="$(pick_free_port 19040)"
STORAGE_PORT="$(pick_free_port 18080)"
LOCALNET_ARGS=(--dir "$TMPDIR_DEMO/localnet" --rpc-port "$RPC_PORT" --metrics-port "$METRICS_PORT" --storage-port "$STORAGE_PORT")
if [ "$NO_STORAGE" -eq 1 ]; then
  LOCALNET_ARGS+=(--no-storage)
else
  LOCALNET_ARGS+=(--storage-fallback)
fi
./scripts/localnet.sh start "${LOCALNET_ARGS[@]}"
# shellcheck disable=SC1090
source "$TMPDIR_DEMO/localnet/env.sh"

step "5. Deploy registry program and verify on-chain header"
REG_ID="$(spel deploy "$BIN" --fee-payer "$LEZ_FEE_PAYER" --no-save)"
REG_ID="$(echo "$REG_ID" | tail -n 1 | tr -d '[:space:]')"
echo "Deployed registry program ID: $REG_ID"
export LEZ_REGISTRY_PROGRAM_ID="$REG_ID"
spel program-info "$REG_ID" --verify "$BIN"

step "6. Prepare clean source snapshot and self-register as Deployer"
SRC_REPO="$TMPDIR_DEMO/src-repo"
mkdir -p "$SRC_REPO"
for rel in \
  Cargo.toml \
  Cargo.lock \
  programs/registry/core/Cargo.toml \
  programs/registry/core/src/lib.rs \
  programs/registry/core/src/error.rs \
  programs/registry/core/src/limits.rs \
  programs/registry/core/src/seeds.rs \
  programs/registry/core/src/types.rs \
  programs/registry/program/Cargo.toml \
  programs/registry/program/src/lib.rs \
  programs/registry/guest/Cargo.toml \
  programs/registry/guest/Cargo.lock \
  programs/registry/guest/src/bin/registry.rs
do
  mkdir -p "$SRC_REPO/$(dirname "$rel")"
  cp "$ROOT/$rel" "$SRC_REPO/$rel"
done
git -C "$SRC_REPO" init -q
git -C "$SRC_REPO" config user.email "demo@example.com"
git -C "$SRC_REPO" config user.name "Demo Evaluator"
git -C "$SRC_REPO" add .
git -C "$SRC_REPO" commit -q -m "snapshot"
COMMIT="$(git -C "$SRC_REPO" rev-parse HEAD)"

VERIFIED_STORE="$TMPDIR_DEMO/verified.json"

"$CLI" --verified-store "$VERIFIED_STORE" register \
  --program "$REG_ID" \
  --name "lez-registry" \
  --version "0.1.0" \
  --author-name "Logos Core" \
  --description "Canonical LEZ Program Registry" \
  --tag "registry,infra" \
  --idl "$ROOT/idl/registry.json" \
  --source "$SRC_REPO" \
  --commit "$COMMIT" \
  --build-tag "r0.1.91.1" \
  --manifest "programs/registry/guest/Cargo.toml" \
  --bin "registry" \
  --fee-payer acct1

step "7. Resolve via CLI and SDK example"
"$CLI" --verified-store "$VERIFIED_STORE" get "$REG_ID"
cargo run -p lez-registry-sdk --example resolve -j "$JOBS" -- "$REG_ID"

step "8. Graceful degradation when storage is unreachable"
DEGRADED_OUT="$("$CLI" --storage-url "http://127.0.0.1:1" --verified-store "$VERIFIED_STORE" get "$REG_ID")"
echo "$DEGRADED_OUT"
echo "$DEGRADED_OUT" | grep -q "IDL:      unavailable" || {
  echo "ERROR: expected 'IDL:      unavailable' in degraded output" >&2
  exit 1
}

step "9. Verify unauthorised deployer registration is refused (expect exit 2)"
set +e
"$CLI" --verified-store "$VERIFIED_STORE" register \
  --program "$REG_ID" \
  --deployer \
  --signer acct2 \
  --fee-payer acct1 \
  --name "spoof" \
  --version "9.9.9"
UNAUTH_RC=$?
set -e
echo "Unauthorised deployer exit code: $UNAUTH_RC"
if [ "$UNAUTH_RC" -ne 2 ]; then
  echo "ERROR: expected exit code 2, got $UNAUTH_RC" >&2
  exit 1
fi

step "10. Register third-party entry (acct2)"
"$CLI" --verified-store "$VERIFIED_STORE" register \
  --program "$REG_ID" \
  --signer acct2 \
  --fee-payer acct1 \
  --name "registry-mirror" \
  --version "0.1.0" \
  --author-name "Community Reviewer" \
  --tag "community"

step "11. Update deployer entry (acct1)"
"$CLI" --verified-store "$VERIFIED_STORE" update \
  --program "$REG_ID" \
  --version "0.1.1" \
  --description "Canonical LEZ Program Registry (updated)" \
  --fee-payer acct1
"$CLI" --verified-store "$VERIFIED_STORE" get "$REG_ID"

step "12. Discovery (list & search)"
"$CLI" --verified-store "$VERIFIED_STORE" list
"$CLI" --verified-store "$VERIFIED_STORE" search "lez-registry"
"$CLI" --verified-store "$VERIFIED_STORE" search --author "Community Reviewer"

step "13. Local Docker source verification"
if [ "$SKIP_VERIFY" -eq 0 ]; then
  require_cmd cargo-risczero
  require_cmd docker
  "$CLI" --verified-store "$VERIFIED_STORE" verify "$REG_ID" --no-git-fallback --jobs "$JOBS"
  "$CLI" --verified-store "$VERIFIED_STORE" verified
else
  echo "Skipped (--skip-verify)"
fi

step "14. Stats"
"$CLI" --verified-store "$VERIFIED_STORE" stats --by-month --verified

printf '\n=== DEMO PASSED ===\n'
