// Declares the backend-agnostic `RegistryService` and adapter interfaces implementing core registry operations.

#pragma once

#include <chrono>
#include <cstdint>
#include <functional>
#include <mutex>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

#include "registry_storage_helper.h"

namespace registry_module::detail {

using JsonMap = nlohmann::json;

struct StorageCallResult {
    bool ipcOk = true;
    std::string ipcError;
    bool success = false;
    nlohmann::json value;
    std::string error;
};

class ILezCoreBackend {
public:
    virtual ~ILezCoreBackend() = default;
    virtual bool getSequencerAddr(std::string& addr_out, std::string& ipc_error) = 0;
    virtual bool getAccountPublic(const std::string& account_id_hex,
                                  std::string& raw_out,
                                  std::string& ipc_error) = 0;
    virtual bool sendGenericPublicTransaction(
        const std::vector<std::string>& account_ids,
        std::uint32_t root_mention,
        const std::vector<bool>& signing_requirements,
        const std::vector<std::uint8_t>& message,
        const std::string& payer_hex,
        const std::vector<std::string>& actor_programs,
        std::string& raw_reply_out,
        std::string& ipc_error) = 0;
};

class IStorageBackend {
public:
    virtual ~IStorageBackend() = default;
    virtual bool isRunning(int timeout_ms) = 0;
    virtual bool ensureSubscriptions() = 0;
    virtual StorageCallResult downloadChunks(const std::string& cid,
                                             std::int64_t chunk_size,
                                             int timeout_ms) = 0;
    virtual void downloadCancel(const std::string& session_id, int timeout_ms) = 0;
    virtual StorageCallResult uploadInit(const std::string& filename,
                                         std::int64_t chunk_size,
                                         int timeout_ms) = 0;
    virtual StorageCallResult uploadChunk(const std::string& session_id,
                                          const std::string& data,
                                          int timeout_ms) = 0;
    virtual StorageCallResult uploadFinalize(const std::string& session_id, int timeout_ms) = 0;
    virtual void uploadCancel(const std::string& session_id, int timeout_ms) = 0;
};

struct RegistryServiceOptions {
    int storageProbeTimeoutMs = 1500;
    int storageDownloadInitTimeoutMs = 4000;
    std::chrono::milliseconds storageDownloadTotalBudget = std::chrono::milliseconds(8500);
    int storageDownloadCancelTimeoutMs = 2000;
    std::chrono::milliseconds storageUploadChunkTimeout = std::chrono::seconds(30);
    std::int64_t storageChunkSize = 65536;
};

/// Pure C++ implementation of all `lez_registry_module` operations over injectable
/// `lez_core` and `storage_module` adapters and real `registry_ffi`.
class RegistryService {
public:
    using PersistencePathFn = std::function<std::string()>;
    using EnvFn = std::function<std::string(const char*)>;

    RegistryService(ILezCoreBackend& lez_core,
                    IStorageBackend& storage,
                    StorageSessionTracker& tracker,
                    PersistencePathFn persistence_path_fn = {},
                    EnvFn env_fn = {},
                    RegistryServiceOptions opts = {});

    JsonMap configure(const std::string& registry_program_id);
    JsonMap programInfo();
    JsonMap resolve(const std::string& program_id);
    JsonMap thirdPartyEntries(const std::string& program_id);
    JsonMap getEntry(const std::string& program_id, const std::string& author);
    JsonMap list();
    JsonMap search(const std::string& query, const std::string& author, const std::string& tag);
    JsonMap fetchIdl(const std::string& cid, const std::string& expected_sha256_hex);

    /// Validates, uploads optional inline `idlJson`, simulates, and submits a `Register` tx
    /// via `lez_core::send_generic_public_transaction` (submission-only semantics; callers needing
    /// block finality should poll `lez_core.poll_transaction_status`).
    JsonMap registerEntry(const std::string& request_json, const std::string& fee_payer_id);

    /// Validates, uploads optional inline `idlJson` (replacing any existing `idlCid`), simulates,
    /// and submits an `Update` tx via `lez_core::send_generic_public_transaction` (submission-only).
    JsonMap update(const std::string& request_json, const std::string& fee_payer_id);

private:
    struct CachedConfig {
        std::string loaderHex;
        std::string clockHex;
        std::string registryId;
        std::string registryIdHex;
    };

    bool ensureConstants(CachedConfig& out, std::string& error);
    bool ensureRegistryProgram(CachedConfig& out, std::string& error);
    bool ensureLezCoreReady(std::string& sequencer_addr, std::string& error);
    nlohmann::json readPublicAccount(const std::string& account_id_hex);
    bool listAllEntries(const std::string& registry_id_hex,
                        nlohmann::json& entries_out,
                        std::string& error);
    bool findNextEmptySlot(const std::string& registry_id_hex,
                           std::uint64_t start_slot,
                           std::uint64_t& slot_out,
                           std::string& error);
    bool readRecommendedTimestamp(const std::string& clock_account_hex,
                                  std::uint64_t& ts_out,
                                  std::string& error);
    bool uploadInlineIdl(const std::string& idl_json,
                         std::string& cid_out,
                         std::string& sha256_hex_out,
                         std::string& error_out);
    nlohmann::json lookupLocalVerification(const std::string& program_id_b58,
                                           const std::string& image_id_hex) const;
    std::string getEnv(const char* name) const;
    std::string persistencePath() const;
    std::string configFilePath() const;

    ILezCoreBackend& lezCore_;
    IStorageBackend& storage_;
    StorageSessionTracker& tracker_;
    PersistencePathFn persistencePathFn_;
    EnvFn envFn_;
    RegistryServiceOptions opts_;

    std::mutex configMutex_;
    std::string programLoaderIdHex_;
    std::string clockAccountIdHex_;
    std::string registryId_;
    std::string registryIdHex_;
    bool registryIdResolved_ = false;
};

}  // namespace registry_module::detail
