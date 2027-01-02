
### Stage 6.1 Steps & Commands (Deploy to Testnet 0.4)

**1. Create and verify a persistent Testnet 0.4 wallet** *(save the printed recovery phrase — `spel deploy` stores the deployer header key in this wallet, which is required to self-register, upgrade, or finalize)*:

```bash
export LEE_WALLET_HOME_DIR="$HOME/logos-wallet-testnet"
export LEZ_SEQUENCER_URL="https://testnet.lez.logos.co"
mkdir -p "$LEE_WALLET_HOME_DIR"

cat > "$LEE_WALLET_HOME_DIR/wallet_config.json" <<'EOF'
{
  "sequencer": {
    "sequencer_addr": "https://testnet.lez.logos.co"
  },
  "seq_poll_timeout": "30s",
  "seq_tx_poll_max_blocks": 15,
  "seq_poll_max_retries": 10,
  "seq_block_poll_max_amount": 100
}
EOF

# Set a real password (or export LEE_WALLET_PASSWORD="" if keeping unencrypted)
wallet check-health
```

**2. Create (or import) the fee-payer account and verify it is funded:**

```bash
# Option A: create a new public account
wallet account new public --label fee-payer

# Option B: import an existing funded testnet secret key
# wallet account import public --secret <HEX_SECRET>
# wallet account label --account-id "Public/<ACCOUNT_ID>" --label fee-payer

export LEZ_FEE_PAYER="$(wallet account id --account-id fee-payer)"
echo "Fee payer: $LEZ_FEE_PAYER"

# Fund $LEZ_FEE_PAYER on Testnet 0.4, (e.g., via Logos Discord/faucet) 
# then confirm non-zero balance:
wallet account get --account-id fee-payer
```

**3. Verify the guest binary and IDL match committed artifacts:**

```bash
cd /home/gokha/lp23/lez-registry
./scripts/check-idl.sh
./scripts/build-guest.sh --check
```

**4. Deploy to Testnet 0.4 and verify the on-chain program header:**

```bash
cd /home/gokha/lp23/lez-registry
BIN="target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin"

# Upgradeable (recommended; add --immutable to lock immediately; add --no-save to leave spel.toml unchanged)
export LEZ_REGISTRY_PROGRAM_ID="$(spel deploy "$BIN" --fee-payer "$LEZ_FEE_PAYER" | tail -n 1 | tr -d '[:space:]')"
echo "Deployed Program ID: $LEZ_REGISTRY_PROGRAM_ID"

spel program-info "$LEZ_REGISTRY_PROGRAM_ID" --verify "$BIN"
```



**5. Record the deployment in the repo:**
- Add `lez-registry/scripts/deploy.sh` (wrapping steps 3–4 cleanly with env/pre-flight checks).
- Create `lez-registry/DEPLOYMENTS.md` recording network (`Testnet 0.4` / `https://testnet.lez.logos.co`), `LEZ_REGISTRY_PROGRAM_ID`, ImageID (`be9fbfd3b9726602e84cfd7c13784934f530bd97015277ebd41625115b05d46b`), binary SHA-256, mutability status, git commit, and deployment date/block.
- Update the Testnet 0.4 Program ID in [lez-registry/README.md](file:///home/gokha/lp23/lez-registry/README.md#L11) (and [spel.toml](file:///home/gokha/lp23/lez-registry/spel.toml) if saved in step 4) and check off 6.1 in [IMPL_PLAN.md](file:///home/gokha/lp23/IMPL_PLAN.md#L231).