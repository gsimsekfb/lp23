#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

spel generate-idl > "$tmp"
diff -u idl/registry.json "$tmp"
echo "IDL matches idl/registry.json"
