#!/usr/bin/env bash

# Regenerates the SPEL IDL from registry_core (lez-registry/programs/registry/core) 
# and verifies it matches the committed idl/registry.json.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

spel generate-idl > "$tmp"
diff -u idl/registry.json "$tmp"
echo "IDL matches idl/registry.json"
