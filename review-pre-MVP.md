

## Fix Plan

Approach is **4 cohesive batches by layer**, running build + tests (and optionally committing) after each:  

1. **On-chain program (`programs/registry`)** first—only if you want the on-chain fixes (monotonic `updated_at_ms`, whitespace validation), since they require rebuilding `registry.bin` and updating `idl/registry.image-id`.
2. **SDK (`crates/sdk`)** — security blockers (`verify.rs`, `storage.rs`), `resolve_entry`, DoS caps, receipt/wallet/slot fixes, and unit tests.
3. **FFI & C++ module (`crates/ffi`, `modules/registry_module`)** — Qt deadlock, timeout budget, slot-race retry, UAF/subscriptions, O(1) `resolve()`, `idlJson` upload, and C++/FFI tests.
4. **CLI, scripts, E2E, CI & docs (`crates/cli`, `tests/e2e`, `scripts/`, `README`/`docs`)** — `LEZ_STORAGE_DIR` precedence, unauthorized `--deployer` check, `stats --verified`, `update --idl-cid`, script/CI/E2E fixes, and doc drift.


## Review - Summary Version

### Blocker

1. **Unsafe `git` fallback in `verify_entry`**  
   mid logic change (security) + change tests

2. **HTTP URL path traversal / arbitrary GET injection in `LogosStorageRest::download`**  
   minor logic change (security) + change tests

3. **Qt main-thread self-deadlock on `storage_module` async transfers**  
   config change (`metadata.json`) + mid logic change (thread safety)

4. **Module `resolve()` storage timeout exceeds 20s `lp_invoke` timeout**  
   minor logic change

5. **Module `registerEntry` slot-race retry is dead code & ignores inclusion reverts**  
   mid logic change

6. **`LEZ_STORAGE_DIR` overrides explicit `--storage-url`**  
   minor logic change + script/test adjustment

7. **CLI unauthorized `--deployer` returns exit `2` even on on-chain success**  
   minor logic change + change tests

8. **`resolve_entry` and CLI `get --author` mislabel `ThirdParty` as `deployer_entry`**  
   mid logic change (API/JSON shape) + change tests

---

### Important

1. **Use-After-Free on C++ module teardown & duplicate subscriptions**  
   mid logic change (lifecycle/memory safety)

2. **Unbounded memory download (OOM) & tar/gzip bomb (disk DoS)**  
   mid logic change (security/limits) + change tests

3. **Module `resolve()` O(N) full scan per call & missing `localVerification`**  
   major logic change (perf + new field plumbing)

4. **Inline `idlJson` upload in module `registerEntry`/`update` (4 bugs)**  
   mid logic change

5. **Closed `lez_core` wallet / RPC errors masked as `"not_found"`**  
   minor logic change

6. **Concurrent `StorageSessionTracker` transfers for same `cid` clobber each other**  
   mid logic change (concurrency)

7. **On-chain `Internal::Apply` allows `updated_at_ms` to move backwards**  
   minor on-chain logic change (requires guest rebuild + new image ID) + change tests

8. **SDK `register_at_slot` and `update` silently succeed when receipt is `None`**  
   minor logic change + change tests

9. **`open_wallet_from_env()` ignores `LEZ_SEQUENCER_URL` and client URL**  
   minor logic change + doc change

10. **Infinite loop in `find_next_empty_slot_from` and `list` at `u64::MAX`**  
    minor logic change

11. **`Fields::validate` accepts whitespace-only strings & omits LP-0023 minimum fields**  
    minor on-chain logic change (requires guest rebuild) or doc change

12. **CLI `stats --verified` inflates `locally_verified_entries`**  
    minor logic change + change tests

13. **CLI `update --idl-cid` without `--idl-sha256` leaves stale hash**  
    minor logic change

14. **Module relies only on `LEZ_REGISTRY_PROGRAM_ID` env var; misleading `networkFingerprint`**  
    mid logic change (persisted config/default)

15. **Scripts & docs failures (`docs/SDK.md`, `README.md`, `localnet.sh`, `examples/resolve.rs`)**  
    minor logic/script change + doc change

16. **Test-quality & CI coverage gaps across Stages 1–5**  
    change tests + CI config change + minor refactoring (C++ mockable adapters)

---

### Minor

1. **Cross-stage duplication & behavioral drift between `crates/ffi` and `crates/sdk`**  
   major code refactoring (shared crate) + minor logic change (align error/search parity)

2. **`crates/ffi/build.rs` mutates tracked `include/registry_ffi.h`**  
   build/CI script change, no change of behavior

3. **Wrong-typed JSON fields / invalid UTF-8 collapse to `"backend_error"`**  
   minor logic change

4. **`cmd_register` uploads artifacts before checking keys/authorization**  
   minor logic change (reorder validation)

5. **Hardcoded 13-file source snapshot allowlist duplicated in 3 places**  
   code refactoring (scripts/tests), no change of behavior

6. **SDK edge cases (tag substring match, clock skew, Windows path, `kill_on_drop`, uncached `list`/`search`)**  
   minor logic change (adding slot-count cache is mid logic change)

7. **CLI edge cases (UTF-8 slice panic, private account acceptance)**  
   minor logic change

8. **Packaging, licensing, duplicate zkVM validation, and dead code**  
   packaging/metadata change + code cleanup/refactoring (removing duplicate on-chain `validate()` requires guest rebuild)

9. **Documentation drift**  
   doc change



## Review - Full Version


## Blocker

### 1. Unsafe `git` fallback in `verify_entry` (arbitrary URL schemes / local file read, symlink escape, unpinned refs)
- **Where:** [verify.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/verify.rs#L191), [verify.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/verify.rs#L387-L465)
- **Why it matters:** `VerifyOptions::default()` enables `allow_git_fallback: true` and passes untrusted on-chain `source_url` and `commit` to `git clone` / `git checkout` after only rejecting leading `-` and NUL bytes. Malicious entries can specify `file:///...`, local paths, `ssh://`/`git@` (SSRF / SSH agent use), or `ext::`, hang waiting for credentials, check out symlinks that escape `src_dir` (`manifest_abs.is_file()` follows symlinks), or point `commit` at a mutable branch/tag instead of a 40-hex commit SHA.
- **Fix:** Restrict `source_url` to `https://` with no userinfo via `url::Url`; validate `commit` as 40-char hex; pass `-c protocol.file.allow=never -c protocol.ext.allow=never -c core.symlinks=false -c submodule.recurse=false` and `GIT_TERMINAL_PROMPT=0`; canonicalize `manifest_abs` and assert it starts with `src_dir.canonicalize()?`.

### 2. HTTP URL path traversal / arbitrary GET injection via untrusted on-chain CID in `LogosStorageRest::download`
- **Where:** [storage.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/storage.rs#L100-L128)
- **Why it matters:** Untrusted on-chain `idl_cid`/`code_cid` is interpolated raw into `format!("{}/api/storage/v1/data/{cid_trimmed}/network/stream", self.base_url)` without validation (unlike `LocalDir::validate_cid`). A malicious CID containing `..`, `?`, or `#` (e.g., `../../debug/info#`) causes any wallet calling `resolve()` to issue arbitrary GET requests to other endpoints on the user's local Logos Storage API.
- **Fix:** Enforce a strict CID charset (`[A-Za-z0-9_-]+`, rejecting `/`, `\`, `..`, `?`, `#`, `%`, whitespace, control chars) and append path segments via `reqwest::Url::path_segments_mut()`.

### 3. Qt main-thread self-deadlock on all `storage_module` async transfers in `lez_registry_module`
- **Where:** [metadata.json](file:///home/gokha/lp23/lez-registry/modules/registry_module/metadata.json#L1-L35), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L472), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L728), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L868), [registry_storage_helper.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_storage_helper.cpp#L85-L88), [registry_storage_helper.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_storage_helper.cpp#L146-L149)
- **Why it matters:** `metadata.json` omits `"concurrency": "multi"`, so Logos Core's generated Qt glue dispatches calls synchronously on the Qt main thread—the same thread that must pump Qt Remote Objects events to deliver `storageDownloadProgress`/`storageDownloadDone`/`storageUploadProgress`. Blocking that thread on `std::condition_variable::wait_for` causes every real `fetchIdl`, `resolve`, and inline `idlJson` upload to self-deadlock until timeout when `storage_module` is running.
- **Fix:** Add `"concurrency": "multi"` to `metadata.json` (while fixing the thread-safety/lifecycle issues in Important #1 and #6) or wait off the Qt main thread.

### 4. Module `resolve()` storage timeout (up to 60s) exceeds `lp_invoke`'s 20s default IPC timeout
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L32), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L452-L453), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L472)
- **Why it matters:** `downloadChunks(..., 30000)` plus `waitDownload(..., 30s)` can block for 60s, exceeding Logos Protocol's 20s default `lp_invoke` timeout. Unresolvable IDL CIDs therefore fail the entire `resolve()` IPC call instead of gracefully returning on-chain metadata + `idl.status = "unavailable"` (violating LP-0023 Reliability).
- **Fix:** Cap the combined IDL fetch budget inside `resolve()` (e.g., 5–8s total across `downloadChunks` and `waitDownload`, cancelling on timeout) so `resolve()` reliably returns well within 20s.

### 5. Module `registerEntry` slot-race retry is dead code against `lez_core` and ignores block-inclusion reverts
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L785-L816)
- **Why it matters:** Retry only triggers when `reply["error"]` contains `"slot already occupied"`, but `lez_core::send_generic_public_transaction` only returns `"send_generic_public_transaction: wallet FFI error <int>"` without propagating guest panic text. It also never re-checks the slot PDA, never polls the transaction receipt (so block-inclusion reverts return `status: "ok"`), and `slot + 1` wraps on `UINT64_MAX`.
- **Fix:** On `attempt == 0` failure, re-read the target slot PDA (matching `sdk/src/tx.rs`) with checked/saturating increment, and either verify the inclusion receipt or document submission-only semantics explicitly.

### 6. `LEZ_STORAGE_DIR` overrides explicit `--storage-url`, breaking `demo.sh --no-storage` and degraded-storage checks
- **Where:** [lib.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/lib.rs#L95-L106), [lib.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/lib.rs#L151-L167), [demo.sh](file:///home/gokha/lp23/lez-registry/scripts/demo.sh#L170-L176)
- **Why it matters:** `CliStorage::from_config` always picks `LocalDir` whenever `LEZ_STORAGE_DIR` is set, ignoring an explicit `--storage-url` CLI flag. Running `./scripts/demo.sh --no-storage` (or triggering storage fallback) exports `LEZ_STORAGE_DIR` in `env.sh`, causing Step 8 (`--storage-url http://127.0.0.1:1 get`) to still read the local directory and abort the demo when `grep -q "IDL:      unavailable"` fails.
- **Fix:** Check `ArgMatches::value_source("storage_url")` (or make `storage_url: Option<String>`) so an explicit `--storage-url` overrides `LEZ_STORAGE_DIR` (and conflicts with explicit `--storage-dir`); also pass `env -u LEZ_STORAGE_DIR` / `.env_remove("LEZ_STORAGE_DIR")` in degraded-storage tests and `demo.sh`.

### 7. CLI unauthorized `--deployer` path returns exit code `2` (`Refused`) even if the tx succeeds on-chain
- **Where:** [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L321-L329), [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L422-L430), [localnet.rs](file:///home/gokha/lp23/lez-registry/crates/cli/tests/localnet.rs#L248-L252), [e2e.rs](file:///home/gokha/lp23/lez-registry/tests/e2e/tests/e2e.rs#L389-L393), [demo.sh](file:///home/gokha/lp23/lez-registry/scripts/demo.sh#L178-L193)
- **Why it matters:** In both `cmd_register` and `cmd_update`, if an unauthorized `--deployer` transaction is accepted (`Ok(tx_hash)`), the CLI polls inclusion without inspecting `get_transaction_receipt(tx_hash)` and still returns `CliError::Refused` (exit code 2). Because `demo.sh`, CLI tests, and E2E tests assert exit code 2, a real on-chain authorization bypass would pass all checks.
- **Fix:** On `Ok(tx_hash)`, fetch `get_transaction_receipt(tx_hash)`; return `CliError::Refused` (exit 2) only if `receipt.success == false`, otherwise return a hard error (exit 1).

### 8. `RegistryClient::resolve_entry` and CLI `get --author <third_party>` mislabel `ThirdParty` entries as `deployer_entry`
- **Where:** [client.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/client.rs#L334-L345), [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L475-L491), [output.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/output.rs#L265-L282)
- **Why it matters:** `resolve_entry` unconditionally populates `ResolvedProgram.deployer_entry = Some(entry.clone())` even when `entry.kind == Kind::ThirdParty`, and CLI `--json` emits it under `"deployer_entry"` with `"third_party_entries": []`. This breaks LP-0023's core trust distinction between deployer and third-party entries.
- **Fix:** Return a dedicated `ResolvedEntry` (with field `entry`) from `resolve_entry`, or place `Kind::ThirdParty` entries under `third_party_entries` / `entry` and keep `deployer_entry: None`.

---

## Important

### 1. Use-After-Free on C++ module teardown & duplicate-subscription corruption on partial failure
- **Where:** [registry_module_impl.h](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.h#L26), [registry_module_impl.h](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.h#L51-L59), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L358-L378), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L448), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L708), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L855)
- **Why it matters:** `SubHandle`s capturing `[this]` are discarded and never cancelled in `aboutToUnload()` or `~RegistryModuleImpl()`, allowing late events to invoke callbacks on a destroyed object. Partial subscription failures leave earlier subscriptions alive so retries register duplicate chunk callbacks (corrupting downloads), and callers ignore `ensureStorageSubscriptions()`'s `bool` return value.
- **Fix:** Store all three `SubHandle`s as members, cancel them on partial failure / `aboutToUnload()` / destructor, and abort storage ops when `ensureStorageSubscriptions()` returns `false`.

### 2. Unbounded memory download (OOM) and tar/gzip bomb (disk DoS) on untrusted storage artifacts
- **Where:** [storage.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/storage.rs#L114-L124), [verify.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/verify.rs#L340-L360), [registry_storage_helper.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_storage_helper.cpp#L54-L57), [api.rs](file:///home/gokha/lp23/lez-registry/crates/ffi/src/api.rs#L480-L496)
- **Why it matters:** `LogosStorageRest::download` buffers full responses into RAM with no size cap; `StorageSessionTracker::onDownloadProgress` + `registry_parse_idl` buffer unbounded base64 chunks into RAM; `unpack_tar_safe` calls `std::io::copy` with no per-file, total-byte, or entry-count limit. Any untrusted on-chain `idl_cid`/`code_cid` can OOM a wallet or fill `/tmp`.
- **Fix:** Enforce bounded streaming downloads (e.g., 2–4 MiB cap for IDLs, configurable larger cap for source tarballs) in both SDK and C++/FFI, and enforce entry-count + cumulative extracted byte caps via `Read::take()` in `unpack_tar_safe`.

### 3. Module `resolve()` runs an unbatched O(N) full-registry scan per call and omits `localVerification`
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L187-L244), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L540-L549), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L564-L572)
- **Why it matters:** Unlike SDK `resolve()` (2 RPC reads) and `IMPL_PLAN.md §1.6`, C++ `resolve()` executes `listAllEntries()` (`2N + 1` sequential synchronous IPC+RPC calls) on every lookup—stalling or hitting the 20s IPC timeout even at 50 programs. It also omits `localVerification` from `~/.config/lez-registry/verified.json`, preventing Logos Core wallets from displaying local verification status.
- **Fix:** Keep `resolve()` O(1) (expose `thirdPartyEntries(program_id)` separately or cache `listAllEntries()` by slot count), and surface `localVerification` matching SDK `resolve()`.

### 4. Inline `idlJson` upload in module `registerEntry`/`update` has 4 bugs
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L701-L740), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L847-L887)
- **Why it matters:** (1) `uploadInit` declares `STORAGE_CHUNK_SIZE = 65536`, but `uploadChunk` sends the entire `idl_json` unchunked; (2) `if (!idl_json.empty() && jsonString(fields, "idlCid").empty())` silently ignores `idlJson` on `update()` whenever cloned `fields` still hold the previous `idlCid`; (3) uploads occur before validating request/fields, leaving orphan blobs; (4) `uploadFinalize` failure leaks the storage session without calling `uploadCancel`.
- **Fix:** Extract a shared upload helper invoked only after validation, chunk `idl_json` in 64 KiB slices, call `uploadCancel` on finalize error, and either reject conflicting `idlJson`+`idlCid` or explicitly replace `fields["idlCid"]`.

### 5. Closed `lez_core` wallet or sequencer RPC errors are silently masked as `"not_found"` in C++ module
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L166-L184)
- **Why it matters:** `lez_core::get_account_public` returns `""` with `call_error.ok() == true` when the wallet is closed or RPC fails. Treating `raw.empty()` as `"not_found"` makes `list()` return 0 entries, `resolve()` return nulls, `programInfo()` return `deployed: false`, and `findNextEmptySlot()` return `0` during outages.
- **Fix:** Verify `lez_core` readiness (e.g., `get_sequencer_addr()` non-empty) before reads and propagate an explicit backend error instead of `"not_found"`.

### 6. Concurrent `StorageSessionTracker` transfers for the same `cid` clobber each other
- **Where:** [registry_storage_helper.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_storage_helper.cpp#L32-L36), [registry_storage_helper.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_storage_helper.cpp#L102-L104), [registry_storage_helper.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_storage_helper.cpp#L120-L124), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L450-L470)
- **Why it matters:** `storage_module` keys sessions by `cid`, so concurrent `fetchIdl`/`resolve` calls for the same CID overwrite `downloads_[cid]`, dropping chunks and failing the second waiter with `"storage_session_missing"`. Also, switching session IDs *after* `downloadChunks` returns leaves a callback race window.
- **Fix:** Serialize or fan-out concurrent waiters per `cid` with reference-counted session state.

### 7. On-chain `Internal::Apply` permits `updated_at_ms` to move backwards (even `< registered_at_ms`)
- **Where:** [lib.rs](file:///home/gokha/lp23/lez-registry/programs/registry/program/src/lib.rs#L228-L245)
- **Why it matters:** Because `Message::Update` accepts any `ts` in `(block_ts - 600_000, block_ts]`, a client can write an `updated_at_ms` earlier than the previous `updated_at_ms` or `registered_at_ms`, violating monotonicity assumed by clients and tests.
- **Fix:** Add `assert!(ts >= entry.updated_at_ms, "updated_at_ms cannot move backwards");` in `Internal::Apply` (requires rebuilding `registry.bin` and updating `idl/registry.image-id`).

### 8. SDK `register_at_slot` and `update` silently succeed when `get_transaction_receipt` returns `None`
- **Where:** [tx.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/tx.rs#L219-L236), [tx.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/tx.rs#L281-L292)
- **Why it matters:** If `get_transaction_receipt(tx_hash)` returns `Ok(None)` (RPC lag or URL mismatch between wallet and `client.rpc()`), both methods skip the `!receipt.success` check and return `Ok(...)` even if the tx reverted. Additionally, `register_at_slot`'s slot-race retry only checks `get_slot(slot).is_some()` without checking whether `entry_address` already exists, wasting a paid retry on duplicate-entry reverts.
- **Fix:** Retry receipt fetch briefly and return an error if still `None`; gate slot-race retry on `get_entry_at(entry_address)?.is_none()`.

### 9. `open_wallet_from_env()` ignores `LEZ_SEQUENCER_URL` and `RegistryClient`'s sequencer URL
- **Where:** [tx.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/tx.rs#L24-L35)
- **Why it matters:** `WalletCore::new_update_chain(..., None, ...)` binds to the URL stored inside `wallet_config.json`, ignoring `LEZ_SEQUENCER_URL` and `RegistryClient::connect()`'s URL. Consumers following `docs/SDK.md` against a custom sequencer read from one node and submit to another (which is why Stage 3 CLI had to bypass this helper).
- **Fix:** Add `open_wallet_with_client(rpc: &SequencerHttpClient)` using `WalletCore::from_env_with_client(rpc.inner().clone())`, make `open_wallet_from_env()` respect `LEZ_SEQUENCER_URL`, and update `docs/SDK.md`.

### 10. Infinite loop in `find_next_empty_slot_from` and `list` when `cursor` reaches `u64::MAX`
- **Where:** [client.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/client.rs#L212-L233), [client.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/client.rs#L351-L365)
- **Why it matters:** When `cursor == u64::MAX`, `cursor.saturating_add(SCAN_BATCH_SIZE as u64)` equals `cursor`, so `(cursor..batch_end)` is empty and the `loop` spins indefinitely; slot `u64::MAX` is also never checked.
- **Fix:** Break or return `Err(SdkError::Validation("slot space exhausted"))` when `batch_end == cursor` (or iterate inclusive ranges with `checked_add`).

### 11. Spec compliance gap: `Fields::validate` accepts whitespace-only required strings and omits LP-0023 minimum fields
- **Where:** [types.rs](file:///home/gokha/lp23/lez-registry/programs/registry/core/src/types.rs#L186-L218)
- **Why it matters:** `check()` only checks `s.is_empty()`, so `"   "` passes for `name`, `version`, and `tags`. Also, LP-0023 states an entry must have "at minimum a name, version, author, description, an IDL pointer, a code pointer, and a registration timestamp", whereas `description`, `idl_cid`, `code_cid`, `source_url`, `commit`, and `build.*` are all optional with no documented rationale in `docs/DESIGN.md`.
- **Fix:** Validate `!s.trim().is_empty()` for required strings and either enforce LP-0023's minimum fields on-chain or explicitly document the intentional relaxation in `docs/DESIGN.md`.

### 12. CLI `stats --verified` inflates `locally_verified_entries` by counting unverified third-party entries
- **Where:** [stats.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/stats.rs#L54-L63), [stats.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/stats.rs#L103-L118), [stats.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/stats.rs#L134-L155), [stats.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/stats.rs#L254-L322), [localnet.rs](file:///home/gokha/lp23/lez-registry/crates/cli/tests/localnet.rs#L429-L443)
- **Why it matters:** `is_locally_verified` checks only `(program_id, image_id)` in `verified.json`, ignoring `VerifiedRecord.{entry_author, entry_kind}` and whether the entry has a source claim—producing `With source claim: 1` alongside `Locally verified: 2` when an unverified third-party entry exists for the same program. Also, `has_source_claim` omits checking non-empty `build.{docker_tag, manifest_path, bin_name}`.
- **Fix:** Match `entry_author` and `entry_kind` for `locally_verified_entries` (optionally reporting `locally_verified_programs` separately), check `build.*` in `has_source_claim`, and tighten test assertions to exact counts.

### 13. CLI `update --idl-cid` without `--idl-sha256` leaves stale `idl_sha256`, breaking resolution
- **Where:** [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L181-L190), [lib.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/lib.rs#L235), [lib.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/lib.rs#L343)
- **Why it matters:** Updating `idl_cid` without `--idl-sha256` keeps the old `base.idl_sha256`, causing subsequent `resolve()` calls to fail with `HashMismatch`. Additionally, `--idl-sha256` lacks `conflicts_with = "idl"` and is silently ignored if both are passed.
- **Fix:** When `--idl-cid` changes without `--idl-sha256`, reset `idl_sha256 = [0u8; 32]` (or reject as usage error), and add `conflicts_with = "idl"` on `idl_sha256` in both `RegisterArgs` and `UpdateArgs`.

### 14. Module relies solely on `LEZ_REGISTRY_PROGRAM_ID` env var; `networkFingerprint` duplicates `programIdHex`
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L144-L164), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L421)
- **Why it matters:** Users installing `lez_registry_module` through Basecamp / `lgpd` (LP-0023 Submission Requirements) have no persisted config or default testnet 0.4 ID, so every method except `fetchIdl` returns `config_missing`. `programInfo()` also sets `networkFingerprint = registryIdHex_`, duplicating `programIdHex`.
- **Fix:** Load/persist config under `instancePersistencePath()` (with env override and testnet 0.4 default), and set `networkFingerprint` to an actual network/sequencer identifier or remove the misleading field.

### 15. Scripts & docs failures on clean checkouts and fallback modes
- **Where:** [SDK.md](file:///home/gokha/lp23/lez-registry/docs/SDK.md#L114-L115), [README.md](file:///home/gokha/lp23/lez-registry/README.md#L189-L196), [localnet.sh](file:///home/gokha/lp23/lez-registry/scripts/localnet.sh#L106), [localnet.sh](file:///home/gokha/lp23/lez-registry/scripts/localnet.sh#L115-L163), [localnet.sh](file:///home/gokha/lp23/lez-registry/scripts/localnet.sh#L198-L206), [demo.sh](file:///home/gokha/lp23/lez-registry/scripts/demo.sh#L166-L168), [resolve.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/examples/resolve.rs#L51-L55)
- **Why it matters:**
  - `docs/SDK.md:115` passes `"."` (`&str`) to `publish_source`, which requires `&Path` (does not compile).
  - `README.md:193` tells users to run `cargo test --workspace -j 4` without building `registry.bin`, which fails on `measure_cycles_register_and_update`.
  - `localnet.sh` leaks background `sequencer_service` if startup fails after line 115, doesn't clean `$DIR/storage_dir` on restart, hides `docker run` stderr, and doesn't `unset` the inactive storage env var in `env.sh`.
  - `examples/resolve.rs` ignores `LEZ_STORAGE_DIR`, so `demo.sh --no-storage` prints `IDL: unavailable` during Step 7's happy path.
- **Fix:** Accept `impl AsRef<Path>` in `publish_source`; add cleanup trap, `$DIR/storage_dir` cleanup, error logging, and `unset` lines in `localnet.sh`; support `LEZ_STORAGE_DIR` in `examples/resolve.rs`; align `README.md` with guest-build prerequisites.

### 16. Significant test-quality & CI coverage gaps across Stages 1–5
- **Where:** [CMakeLists.txt](file:///home/gokha/lp23/lez-registry/modules/registry_module/tests/CMakeLists.txt#L6-L18), [ffi.rs](file:///home/gokha/lp23/lez-registry/crates/ffi/src/ffi.rs#L195-L227), [lib.rs](file:///home/gokha/lp23/lez-registry/programs/registry/program/src/lib.rs#L249-L697), [client.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/client.rs#L424-L730), [verify.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/verify.rs#L536-L548), [localnet.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/tests/localnet.rs#L163-L173), [e2e.rs](file:///home/gokha/lp23/lez-registry/tests/e2e/tests/e2e.rs#L195-L269), [e2e.rs](file:///home/gokha/lp23/lez-registry/tests/e2e/tests/e2e.rs#L365-L431), [e2e.rs](file:///home/gokha/lp23/lez-registry/tests/e2e/tests/e2e.rs#L644-L645), [ci.yml](file:///home/gokha/lp23/.github/workflows/ci.yml#L45-L46), [ci.yml](file:///home/gokha/lp23/.github/workflows/ci.yml#L154-L159)
- **Why it matters:**
  - **C++ / FFI:** `registry_module_impl.cpp` (947 lines, all 8 public methods) has zero C++ test coverage; `ffi.rs` only tests 1 of 10 C-ABI functions across `extern "C"`.
  - **On-chain / SDK:** Missing negative unit tests for `handle_internal` auth/sender checks, `Update` auth, `ts` overflow, `resolve_entry`, multi-batch `list()`, `LogosStorageRest`, and `verify_entry` mismatch. `measure_cycles_register_and_update` isn't `#[ignore]`d (breaking clean `cargo test`), while `compute_image_id_matches_stage1_guest_if_present` silently returns `Ok` when `registry.bin` is absent.
  - **E2E / CI:** CI leaves `LEZ_E2E_STORAGE=auto` with floating `:latest` image, so broken Docker storage silently falls back to `LocalDir` while CI stays green. Refusal checks in `sdk/tests/localnet.rs` and `tests/e2e/tests/e2e.rs` use bare `.expect_err()` instead of asserting `ExecutionFailureKind::SimulatedRevert(_)`. `e2e.rs:644-645` calls `std::env::set_var` inside multi-threaded `#[tokio::test]` (UB), discards `bad_upd_mentions` (`e2e.rs:430`), and omits E2E tests for duplicate entry, slot-race retry, CLI unauthorized update, and verify mismatch.
- **Fix:** Inject mockable `lez_core`/`storage_module` adapters to test `RegistryModuleImpl` against real `registry_ffi`; test all 11 C-ABI functions; mark both guest-binary tests `#[ignore]` and run them explicitly in CI; set `LEZ_E2E_STORAGE=docker` with a pinned image in CI; assert `SimulatedRevert` specifically; replace `std::env::set_var` in `e2e.rs` with explicit wallet paths; add missing negative tests.

---

## Minor

### 1. Cross-stage duplication & behavioral drift between `crates/ffi` and `crates/sdk`
- **Where:** [Cargo.toml](file:///home/gokha/lp23/lez-registry/crates/ffi/Cargo.toml#L11-L16), [api.rs](file:///home/gokha/lp23/lez-registry/crates/ffi/src/api.rs#L101-L125), [api.rs](file:///home/gokha/lp23/lez-registry/crates/ffi/src/api.rs#L480-L614), [search.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/search.rs#L64-L93), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L237), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L336), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L519-L531)
- **Why it matters:** `crates/ffi` re-implements SDK address/hash/clock/IDL/search/tx-planning logic instead of sharing a no-I/O crate, creating drift: `ffi` `search` matches hex IDs while `sdk` matches base58 only; C++ `listAllEntries`/`resolve` silently swallow corrupt account state while `getEntry` and SDK return errors; invalid `expectedSha256Hex` is misclassified as `parse_failed`.
- **Fix:** Extract shared pure-Rust host logic (or feature-gate SDK without Tokio/RPC) and align error handling across `resolve`, `list`, and `getEntry`.

### 2. `crates/ffi/build.rs` mutates the tracked source tree during builds
- **Where:** [build.rs](file:///home/gokha/lp23/lez-registry/crates/ffi/build.rs#L4-L12)
- **Why it matters:** Writing directly to `$CARGO_MANIFEST_DIR/include/registry_ffi.h` breaks read-only source trees, dirties git status on builds, omits `rerun-if-changed=Cargo.toml`, and has no CI drift check.
- **Fix:** Write to `OUT_DIR` during normal builds and check/update `include/registry_ffi.h` via an explicit script + CI drift check (like `scripts/check-idl.sh`).

### 3. Wrong-typed optional JSON fields and invalid UTF-8 collapse to `"backend_error"` in C++ module
- **Where:** [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L90), [registry_module_impl.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.cpp#L745-L746)
- **Why it matters:** `req.value("authorizeSigner", true)`, `req.value("initialSlot", 0)`, and `request.dump()` throw on wrong JSON types (`null`/negative) or invalid UTF-8, causing `guarded()` to report `"backend_error"` instead of `"bad_request"`.
- **Fix:** Validate JSON field types and UTF-8 explicitly and return `"bad_request"`.

### 4. `cmd_register` uploads `--idl` and `--source` before validating wallet keys or authorization
- **Where:** [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L247-L295), [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L333-L337)
- **Why it matters:** Passing `--idl`/`--source` with an unauthorized `--deployer` or missing signer key mutates storage unnecessarily and turns a refused/usage outcome into a storage error if storage is down.
- **Fix:** Validate signer keys, `--deployer` preconditions, and non-upload fields before uploading artifacts.

### 5. Hardcoded 13-file source snapshot allowlist duplicated in 3 places
- **Where:** [demo.sh](file:///home/gokha/lp23/lez-registry/scripts/demo.sh#L134-L149), [e2e.rs](file:///home/gokha/lp23/lez-registry/tests/e2e/tests/e2e.rs#L149-L165), [localnet.rs](file:///home/gokha/lp23/lez-registry/crates/cli/tests/localnet.rs#L52-L68)
- **Why it matters:** All three hardcode the exact 13 files under `programs/registry/` plus root `Cargo.toml`/`Cargo.lock` (whose other workspace members are omitted); adding any source file silently breaks all three.
- **Fix:** Copy `programs/registry/{core,program,guest}` dynamically (excluding `target/`) via a shared helper, omitting unused root `Cargo.toml`/`Cargo.lock`.

### 6. SDK edge cases: tag substring matching, clock skew, Windows `VerifiedStore`, child process cleanup, and uncached `list()`/`search()`
- **Where:** [search.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/search.rs#L90-L98), [rpc.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/rpc.rs#L155-L163), [verify.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/verify.rs#L88-L104), [verify.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/verify.rs#L459-L473), [client.rs](file:///home/gokha/lp23/lez-registry/crates/sdk/src/client.rs#L342-L388)
- **Why it matters:** `SearchQuery::tag` matches substrings (`"ai"` matches `"chain"`) and uses ASCII-only folding; `recommended_timestamp_ms` reverts if the local clock is >5 min ahead of the sequencer; `VerifiedStore::default_path` lacks empty-`HOME` and Windows `APPDATA`/`USERPROFILE` handling; `git`/`cargo risczero` commands lack `.kill_on_drop(true)`; and `IMPL_PLAN.md §1.6`'s slot-count cache for `list()`/`search()` is not implemented.
- **Fix:** Use exact Unicode case-folded tag equality; handle empty `HOME` and Windows paths; set `.kill_on_drop(true)`; document clock-sync assumptions or fall back to `clock_ts`; optionally add the slot-count cache.

### 7. CLI edge cases: UTF-8 slice panic risk and private-account acceptance
- **Where:** [output.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/output.rs#L514-L518), [commands.rs](file:///home/gokha/lp23/lez-registry/crates/cli/src/commands.rs#L64-L73)
- **Why it matters:** `&rec.image_id[..14]` can panic on non-ASCII corrupted `verified.json` content; `resolve_account_arg` accepts `AccountIdWithPrivacy::Private` labels even though registry calls are public-only.
- **Fix:** Use `.chars().take(14)` / `truncate()` and reject `Private` labels with `CliError::Usage`.

### 8. Packaging, licensing, zkVM cycle waste, and dead code
- **Where:** [Cargo.toml](file:///home/gokha/lp23/lez-registry/programs/registry/guest/Cargo.toml#L1-L6), [flake.nix](file:///home/gokha/lp23/lez-registry/flake.nix#L37), [flake.nix](file:///home/gokha/lp23/lez-registry/flake.nix#L55), [flake.nix](file:///home/gokha/lp23/lez-registry/modules/registry_module/flake.nix#L22), [lib.rs](file:///home/gokha/lp23/lez-registry/programs/registry/program/src/lib.rs#L148), [lib.rs](file:///home/gokha/lp23/lez-registry/programs/registry/program/src/lib.rs#L241), [types.rs](file:///home/gokha/lp23/lez-registry/programs/registry/core/src/types.rs#L285-L305), [registry_module_impl.h](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_module_impl.h#L60), [registry_account_read.cpp](file:///home/gokha/lp23/lez-registry/modules/registry_module/src/registry_account_read.cpp#L73-L94)
- **Why it matters:** Standalone `guest/Cargo.toml` omits `license = "MIT OR Apache-2.0"` (required by LP-0023); `lez-registry/flake.nix` pins Rust `1.94.0` vs workspace/CI `1.98.1` and sets `doCheck = false` on `registry_ffi`; `modules/registry_module/flake.nix` uses `path:../..` (breaks remote subdirectory flake eval); `Internal::Apply` runs `fields.validate()` a second time inside the zkVM; `entry_size_small` test doesn't max all fields; `constantsLoaded_`, `actorStateHex()`, and `normalizeAccountHex`'s `LezCoreClient&` parameter are dead code.
- **Fix:** Add dual license to `guest/Cargo.toml`, align Nix Rust version / `doCheck` / catalog flake path, remove duplicate validation/dead code, and max all fields in `entry_size_small`.

### 9. Documentation drift
- **Where:** [architecture.md](file:///home/gokha/lp23/architecture.md#L20), [architecture.md](file:///home/gokha/lp23/architecture.md#L41-L47), [impl_stages.md](file:///home/gokha/lp23/impl_stages.md#L30), [README.md](file:///home/gokha/lp23/lez-registry/README.md#L160)
- **Why it matters:** `architecture.md` still shows `MOD --> SDK`, `SDK --> STM`, and offline docker verification (contradicting actual FFI/REST/`cargo fetch` implementation); `impl_stages.md` says `lez-registry/.github/workflows/` instead of repo-root `.github/workflows/ci.yml`; `README.md:160` uses undefined `$WAL_HOME` instead of `$LEE_WALLET_HOME_DIR`.
- **Fix:** Update those lines to match the actual repository layout and environment variable names.