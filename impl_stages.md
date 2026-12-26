**Stage 0: Spikes and environment (≈3–4 days):**
- ~/lp23-deps/
- lp23-deps.md

**Stage 1: Registry program (≈1 week):**
- lez-registry/programs/registry/core/
- lez-registry/programs/registry/program/
- lez-registry/programs/registry/guest/
- lez-registry/idl/registry.json
- lez-registry/spel.toml
- lez-registry/scripts/build-guest.sh
- lez-registry/scripts/check-idl.sh

**Stage 2: SDK (Rust) (≈1 week):**
- lez-registry/crates/sdk/

**Stage 3: CLI (≈3–4 days):**
- lez-registry/crates/cli/

**Stage 4: Logos Core module + catalog (≈1 week):**
- lez-registry/crates/ffi/
- lez-registry/modules/registry_module/

**Stage 5: Tests, CI, cycles, docs (≈4–5 days):**
- lez-registry/tests/e2e/
- lez-registry/docs/
- lez-registry/scripts/demo.sh
- lez-registry/scripts/localnet.sh
- lez-registry/.github/workflows/
- lez-registry/README.md

**Stage 6: Testnet 0.4 launch = MVP release (≈2–3 days):**
- lez-registry/DEPLOYMENTS.md
- lez-registry/scripts/deploy.sh

**Stage 7: Adoption tooling (make registering and integrating very easy) (≈1–2 weeks, overlaps Stage 8):**
- lez-registry/crates/cli/
- lez-registry/.github/actions/lez-registry-action/
- lez-registry/templates/ui_qml/
- lez-registry/modules/registry_browser_ui/

**Stage 8: Adoption campaign and evidence (≥ 2 months, starts right after Stage 6):**
- lez-registry/docs/ADOPTION.md

**Stage 9: Optional hardening (only if time or feedback calls for it):**
- lez-registry/programs/registry/
- lez-registry/idl/registry.json
- lez-registry/crates/sdk/
- lez-registry/crates/cli/
- lez-registry/modules/registry_module/
- lez-registry/crates/indexer/

**Stage 10: Submission:**
- LP-0000.md
