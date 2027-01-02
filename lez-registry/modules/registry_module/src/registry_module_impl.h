// Declares the `RegistryModuleImpl` Logos Core universal module interface for the LEZ Program Registry.

#pragma once

#include <memory>
#include <string>

#include <logos_json.h>
#include <logos_module_context.h>

// Universal Logos core module for the LEZ Program Registry (LP-0023).
// Public methods form the generated LIDL API — keep every declaration on a
// single line ending with ';' inside clang-format off so logos-cpp-generator
// emits every method verbatim.
//
// Rust `registry_ffi` owns PDA derivation, Borsh codecs, header/clock decoding,
// IDL validation, search filtering, and transaction planning. `lez_core` owns
// wallet/account I/O and transaction submission. Optional `storage_module` owns
// Logos Storage uploads/downloads (when absent or stopped, reads degrade
// gracefully with `idl.status = "unavailable"`).
//
// clang-format off
class RegistryModuleImpl : public LogosModuleContext {
public:
    RegistryModuleImpl();
    ~RegistryModuleImpl() override;

    /// Persists and activates `registry_program_id` (base58 or 32-byte hex) in module persistence config.
    LogosMap configure(const std::string& registry_program_id);

    /// Returns `{status,error,programId,programIdHex,sequencerAddr,networkFingerprint,deployed,imageIdHex,immutable,firstSegment,storageAvailable}`. Reads LEZ_REGISTRY_PROGRAM_ID or persisted config.
    LogosMap programInfo();

    /// O(1) resolution of `program_id` (base58 or 32-byte hex) to `{status,error,programId,programIdHex,header,deployerEntry,localVerification,idl}`. Degrades gracefully if storage or IDL is unavailable.
    LogosMap resolve(const std::string& program_id);

    /// Lists community third-party entries registered for `program_id` (base58 or 32-byte hex).
    LogosMap thirdPartyEntries(const std::string& program_id);

    /// Reads a registry entry for `program_id`. Empty `author` reads the deployer entry PDA; non-empty `author` reads the third-party entry PDA.
    LogosMap getEntry(const std::string& program_id, const std::string& author);

    /// Enumerates all registered entries across contiguous slots 0..first-empty.
    LogosMap list();

    /// Filters registered entries client-side by `query`, `author`, and `tag` (case-insensitive; exact match for `tag`; empty strings disable a filter).
    LogosMap search(const std::string& query, const std::string& author, const std::string& tag);

    /// Fetches an IDL by `cid` from `storage_module` and validates SHA-256 against `expected_sha256_hex` (optional) and SPEL v2 schema. Degrades gracefully to `idl.status = "unavailable"`.
    LogosMap fetchIdl(const std::string& cid, const std::string& expected_sha256_hex);

    /// Registers a program entry from JSON `request_json` (`{programId, signer, fields, idlJson?, authorizeSigner?, initialSlot?}`) paid by `fee_payer_id`. Retries once on slot race.
    LogosMap registerEntry(const std::string& request_json, const std::string& fee_payer_id);

    /// Updates an existing entry from JSON `request_json` (`{programId, signer, fields, idlJson?}`) paid by `fee_payer_id`. Inline `idlJson` replaces any prior `idlCid`.
    LogosMap update(const std::string& request_json, const std::string& fee_payer_id);

protected:
    void onContextReady() override;
    LogosShutdown aboutToUnload() override;

private:
    struct ImplState;
    std::unique_ptr<ImplState> state_;
};
// clang-format on
