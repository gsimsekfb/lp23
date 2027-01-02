// Implements `RegistryService` configuration, resolution, discovery, IDL storage I/O, and transaction submission via `registry_ffi`.

#include "registry_service.h"

#include "registry_account_read.h"
#include "registry_transaction.h"

#include <algorithm>
#include <cctype>
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <memory>
#include <string>
#include <utility>
#include <vector>

extern "C" {
#include "registry_ffi.h"
}

namespace registry_module::detail {

namespace {

using json = nlohmann::json;

constexpr char REGISTRY_PROGRAM_ID_ENV[] = "LEZ_REGISTRY_PROGRAM_ID";
constexpr char CONFIG_FILE_NAME[] = "config.json";
constexpr char CONFIG_KEY_PROGRAM_ID[] = "registryProgramId";
constexpr std::uint64_t MAX_SLOT_SCAN = 10000;

bool registryDebug() {
    static const bool enabled = std::getenv("REGISTRY_DEBUG") != nullptr;
    return enabled;
}

#define REGISTRY_TRACE(msg)                                                   \
    do {                                                                      \
        if (registryDebug()) std::cerr << "[registry-debug] " << msg << '\n'; \
    } while (false)

std::string trim(const std::string& value) {
    std::size_t begin = 0;
    std::size_t end = value.size();
    while (begin < end && std::isspace(static_cast<unsigned char>(value[begin]))) ++begin;
    while (end > begin && std::isspace(static_cast<unsigned char>(value[end - 1]))) --end;
    return value.substr(begin, end - begin);
}

std::string defaultGetEnv(const char* name) {
    const char* value = std::getenv(name);
    return value == nullptr ? std::string() : std::string(value);
}

std::string jsonString(const json& obj, const char* key) {
    if (!obj.is_object()) return {};
    const auto it = obj.find(key);
    return it != obj.end() && it->is_string() ? it->get<std::string>() : std::string();
}

JsonMap publicOk() {
    return {{"status", "ok"}, {"error", ""}};
}

JsonMap publicError(const std::string& error) {
    return {{"status", "error"}, {"error", error}};
}

template <typename Fn>
JsonMap guarded(Fn&& fn) noexcept {
    try {
        return fn();
    } catch (const std::exception& e) {
        REGISTRY_TRACE("caught exception: " << e.what());
    } catch (...) {
        REGISTRY_TRACE("caught unknown exception");
    }
    return publicError("backend_error");
}

struct FfiResult {
    bool ok = false;
    json value;
    std::string error;
};

FfiResult callFfi(char* (*op)(const char*), const json& request) {
    std::string payload;
    try {
        payload = request.dump(-1, ' ', false, json::error_handler_t::strict);
    } catch (const json::type_error&) {
        return {false, json(), "bad_request"};
    }

    std::unique_ptr<char, decltype(&registry_free)> response(
        op(payload.c_str()),
        &registry_free);
    if (!response) {
        REGISTRY_TRACE("registry_ffi returned null");
        return {false, json(), "backend_error"};
    }
    const json doc = json::parse(response.get(), nullptr, false);
    if (!doc.is_object()) {
        REGISTRY_TRACE("registry_ffi returned malformed JSON");
        return {false, json(), "backend_error"};
    }
    const auto ok = doc.find("ok");
    if (ok == doc.end() || !ok->is_boolean()) {
        return {false, json(), "backend_error"};
    }
    if (!ok->get<bool>()) {
        return {false, json(), jsonString(doc, "error")};
    }
    const auto value = doc.find("value");
    if (value == doc.end() || !value->is_object()) {
        return {false, json(), "backend_error"};
    }
    return {true, *value, {}};
}

json idlUnavailable(const std::string& kind, const std::string& detail) {
    return {
        {"status", "unavailable"},
        {"reason", {{"kind", kind}, {"detail", detail}}},
    };
}

std::uint64_t wallClockMs() {
    const auto now = std::chrono::system_clock::now().time_since_epoch();
    return static_cast<std::uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(now).count());
}

std::string normalizeAccountHex(const std::string& raw) {
    const FfiResult res = callFfi(registry_derive_addresses, {{"registryId", raw}});
    if (res.ok) {
        return jsonString(res.value, "registryIdHex");
    }
    return {};
}

json parseIdlEnvelopeFromFfi(const FfiResult& ffi) {
    if (!ffi.ok) {
        if (ffi.error == "invalid_hash") {
            return idlUnavailable("invalid_hash",
                                  "expectedSha256Hex is not a valid 32-byte hex hash");
        }
        return idlUnavailable("parse_failed", ffi.error.empty() ? "backend_error" : ffi.error);
    }
    if (ffi.value.value("available", false)) {
        return {
            {"status", "available"},
            {"sha256Hex", jsonString(ffi.value, "sha256Hex")},
            {"rawJson", jsonString(ffi.value, "rawJson")},
            {"idl", ffi.value.value("idl", json::object())},
        };
    }
    const json reason = ffi.value.value("reason", json::object());
    const std::string kind = jsonString(reason, "kind");
    return idlUnavailable(kind.empty() ? "parse_failed" : kind, jsonString(reason, "detail"));
}

bool readOptionalBool(const json& obj, const char* key, bool fallback, bool& out) {
    const auto it = obj.find(key);
    if (it == obj.end()) {
        out = fallback;
        return true;
    }
    if (!it->is_boolean()) return false;
    out = it->get<bool>();
    return true;
}

bool readOptionalU64(const json& obj,
                     const char* key,
                     bool& present_out,
                     std::uint64_t& out) {
    const auto it = obj.find(key);
    if (it == obj.end()) {
        present_out = false;
        out = 0;
        return true;
    }
    if (!it->is_number_unsigned()) return false;
    present_out = true;
    out = it->get<std::uint64_t>();
    return true;
}

bool readOptionalString(const json& obj, const char* key, std::string& out) {
    const auto it = obj.find(key);
    if (it == obj.end()) {
        out.clear();
        return true;
    }
    if (!it->is_string()) return false;
    out = it->get<std::string>();
    return true;
}

bool isValidUtf8(const std::string& input) {
    const auto* bytes = reinterpret_cast<const unsigned char*>(input.data());
    std::size_t i = 0;
    const std::size_t n = input.size();
    while (i < n) {
        const unsigned char b = bytes[i];
        if (b <= 0x7F) {
            ++i;
        } else if ((b & 0xE0) == 0xC0) {
            if (i + 1 >= n || (bytes[i + 1] & 0xC0) != 0x80) return false;
            const std::uint32_t cp = ((b & 0x1F) << 6) | (bytes[i + 1] & 0x3F);
            if (cp < 0x80) return false;
            i += 2;
        } else if ((b & 0xF0) == 0xE0) {
            if (i + 2 >= n || (bytes[i + 1] & 0xC0) != 0x80 || (bytes[i + 2] & 0xC0) != 0x80) {
                return false;
            }
            const std::uint32_t cp =
                ((b & 0x0F) << 12) | ((bytes[i + 1] & 0x3F) << 6) | (bytes[i + 2] & 0x3F);
            if (cp < 0x800 || (cp >= 0xD800 && cp <= 0xDFFF)) return false;
            i += 3;
        } else if ((b & 0xF8) == 0xF0) {
            if (i + 3 >= n || (bytes[i + 1] & 0xC0) != 0x80 || (bytes[i + 2] & 0xC0) != 0x80 ||
                (bytes[i + 3] & 0xC0) != 0x80) {
                return false;
            }
            const std::uint32_t cp = ((b & 0x07) << 18) | ((bytes[i + 1] & 0x3F) << 12) |
                                     ((bytes[i + 2] & 0x3F) << 6) | (bytes[i + 3] & 0x3F);
            if (cp < 0x10000 || cp > 0x10FFFF) return false;
            i += 4;
        } else {
            return false;
        }
    }
    return true;
}

bool readConfigFileProgramId(const std::string& path, std::string& out) {
    if (path.empty()) return false;
    std::ifstream in(path);
    if (!in.is_open()) return false;
    const json doc = json::parse(in, nullptr, false);
    if (!doc.is_object()) return false;
    const std::string val = trim(jsonString(doc, CONFIG_KEY_PROGRAM_ID));
    if (val.empty()) return false;
    out = val;
    return true;
}

bool writeConfigFileProgramId(const std::string& dir,
                              const std::string& path,
                              const std::string& program_id) {
    if (dir.empty() || path.empty()) return true;
    std::error_code ec;
    std::filesystem::create_directories(dir, ec);
    if (ec) return false;

    const std::string tmp_path = path + ".tmp";
    std::ofstream out(tmp_path, std::ios::trunc);
    if (!out.is_open()) return false;
    const json doc = {{CONFIG_KEY_PROGRAM_ID, program_id}};
    out << doc.dump(2) << '\n';
    out.flush();
    if (!out.good()) {
        out.close();
        std::filesystem::remove(tmp_path, ec);
        return false;
    }
    out.close();
    std::filesystem::rename(tmp_path, path, ec);
    if (ec) {
        std::filesystem::remove(tmp_path, ec);
        return false;
    }
    return true;
}

}  // namespace

RegistryService::RegistryService(ILezCoreBackend& lez_core,
                                 IStorageBackend& storage,
                                 StorageSessionTracker& tracker,
                                 PersistencePathFn persistence_path_fn,
                                 EnvFn env_fn,
                                 RegistryServiceOptions opts)
    : lezCore_(lez_core),
      storage_(storage),
      tracker_(tracker),
      persistencePathFn_(std::move(persistence_path_fn)),
      envFn_(env_fn ? std::move(env_fn) : EnvFn(defaultGetEnv)),
      opts_(opts) {}

std::string RegistryService::getEnv(const char* name) const {
    return envFn_ ? envFn_(name) : std::string();
}

std::string RegistryService::persistencePath() const {
    return persistencePathFn_ ? trim(persistencePathFn_()) : std::string();
}

std::string RegistryService::configFilePath() const {
    const std::string dir = persistencePath();
    if (dir.empty()) return {};
    return (std::filesystem::path(dir) / CONFIG_FILE_NAME).string();
}

bool RegistryService::ensureConstants(CachedConfig& out, std::string& error) {
    const std::lock_guard<std::mutex> lock(configMutex_);
    if (!programLoaderIdHex_.empty() && !clockAccountIdHex_.empty()) {
        out.loaderHex = programLoaderIdHex_;
        out.clockHex = clockAccountIdHex_;
        return true;
    }
    const FfiResult res = callFfi(registry_constants, json::object());
    if (!res.ok) {
        error = res.error.empty() ? "backend_error" : res.error;
        return false;
    }
    const std::string loader_hex = jsonString(res.value, "programLoaderIdHex");
    const std::string clock_hex = jsonString(res.value, "clockAccountIdHex");
    if (loader_hex.empty() || clock_hex.empty()) {
        error = "backend_error";
        return false;
    }
    programLoaderIdHex_ = loader_hex;
    clockAccountIdHex_ = clock_hex;
    out.loaderHex = loader_hex;
    out.clockHex = clock_hex;
    return true;
}

bool RegistryService::ensureRegistryProgram(CachedConfig& out, std::string& error) {
    const std::lock_guard<std::mutex> lock(configMutex_);
    if (registryIdResolved_) {
        out.registryId = registryId_;
        out.registryIdHex = registryIdHex_;
        return true;
    }

    std::string configured = trim(getEnv(REGISTRY_PROGRAM_ID_ENV));
    if (configured.empty()) {
        readConfigFileProgramId(configFilePath(), configured);
    }
    if (configured.empty()) {
        error = "config_missing";
        return false;
    }

    const FfiResult res = callFfi(registry_derive_addresses, {{"registryId", configured}});
    if (!res.ok) {
        error = "config_invalid";
        return false;
    }
    const std::string reg_id = jsonString(res.value, "registryId");
    const std::string reg_hex = jsonString(res.value, "registryIdHex");
    if (reg_id.empty() || reg_hex.empty()) {
        error = "config_invalid";
        return false;
    }
    registryId_ = reg_id;
    registryIdHex_ = reg_hex;
    registryIdResolved_ = true;
    out.registryId = reg_id;
    out.registryIdHex = reg_hex;
    return true;
}

bool RegistryService::ensureLezCoreReady(std::string& sequencer_addr, std::string& error) {
    std::string ipc_error;
    if (!lezCore_.getSequencerAddr(sequencer_addr, ipc_error)) {
        REGISTRY_TRACE("lez_core get_sequencer_addr failed: " << ipc_error);
        error = "backend_error";
        return false;
    }
    sequencer_addr = trim(sequencer_addr);
    if (sequencer_addr.empty()) {
        error = "wallet_not_ready";
        return false;
    }
    return true;
}

json RegistryService::readPublicAccount(const std::string& account_id_hex) {
    json read = {{"id", account_id_hex}, {"status", "not_found"}};
    std::string raw;
    std::string ipc_error;
    if (!lezCore_.getAccountPublic(account_id_hex, raw, ipc_error)) {
        REGISTRY_TRACE("lez_core get_account_public failed: " << ipc_error);
        read["status"] = "backend_error";
        return read;
    }
    if (raw.empty()) return read;

    json account;
    if (!parseLezAccount(raw, account)) {
        REGISTRY_TRACE("malformed account JSON for " << account_id_hex);
        read["status"] = "backend_error";
        return read;
    }
    read["status"] = "ok";
    read["account"] = std::move(account);
    return read;
}

bool RegistryService::listAllEntries(const std::string& registry_id_hex,
                                     json& entries_out,
                                     std::string& error) {
    entries_out = json::array();
    std::vector<std::string> entry_addrs;

    for (std::uint64_t slot = 0; slot < MAX_SLOT_SCAN; ++slot) {
        const FfiResult derived = callFfi(registry_derive_addresses, {
            {"registryId", registry_id_hex},
            {"slot", slot},
        });
        if (!derived.ok) {
            error = derived.error.empty() ? "backend_error" : derived.error;
            return false;
        }
        const std::string slot_hex = jsonString(derived.value, "slotAddressHex");
        const json slot_read = readPublicAccount(slot_hex);
        const std::string read_status = jsonString(slot_read, "status");
        if (read_status == "backend_error") {
            error = "backend_error";
            return false;
        }
        if (read_status == "not_found") break;

        const FfiResult decoded = callFfi(registry_decode_slot, {
            {"registryId", registry_id_hex},
            {"account", slot_read},
        });
        if (!decoded.ok) {
            error = decoded.error.empty() ? "backend_error" : decoded.error;
            return false;
        }
        if (jsonString(decoded.value, "state") != "slot") break;
        entry_addrs.push_back(jsonString(decoded.value, "entryAddressHex"));
    }

    for (const std::string& addr_hex : entry_addrs) {
        const json read = readPublicAccount(addr_hex);
        const std::string read_status = jsonString(read, "status");
        if (read_status == "backend_error") {
            error = "backend_error";
            return false;
        }
        if (read_status == "not_found") continue;

        const FfiResult decoded = callFfi(registry_decode_entry, {
            {"registryId", registry_id_hex},
            {"account", read},
        });
        if (!decoded.ok) {
            error = decoded.error.empty() ? "backend_error" : decoded.error;
            return false;
        }
        if (jsonString(decoded.value, "state") == "entry" && decoded.value.contains("entry")) {
            entries_out.push_back(decoded.value["entry"]);
        }
    }
    return true;
}

bool RegistryService::findNextEmptySlot(const std::string& registry_id_hex,
                                        std::uint64_t start_slot,
                                        std::uint64_t& slot_out,
                                        std::string& error) {
    if (start_slot >= MAX_SLOT_SCAN) {
        error = "no_empty_slot";
        return false;
    }
    for (std::uint64_t slot = start_slot; slot < MAX_SLOT_SCAN; ++slot) {
        const FfiResult derived = callFfi(registry_derive_addresses, {
            {"registryId", registry_id_hex},
            {"slot", slot},
        });
        if (!derived.ok) {
            error = derived.error.empty() ? "backend_error" : derived.error;
            return false;
        }
        const std::string slot_hex = jsonString(derived.value, "slotAddressHex");
        const json slot_read = readPublicAccount(slot_hex);
        const std::string read_status = jsonString(slot_read, "status");
        if (read_status == "backend_error") {
            error = "backend_error";
            return false;
        }
        if (read_status == "not_found") {
            slot_out = slot;
            return true;
        }
        const FfiResult decoded = callFfi(registry_decode_slot, {
            {"registryId", registry_id_hex},
            {"account", slot_read},
        });
        if (!decoded.ok) {
            error = decoded.error.empty() ? "backend_error" : decoded.error;
            return false;
        }
        if (jsonString(decoded.value, "state") == "empty") {
            slot_out = slot;
            return true;
        }
    }
    error = "no_empty_slot";
    return false;
}

bool RegistryService::readRecommendedTimestamp(const std::string& clock_account_hex,
                                               std::uint64_t& ts_out,
                                               std::string& error) {
    const json clk_read = readPublicAccount(clock_account_hex);
    const std::string read_status = jsonString(clk_read, "status");
    if (read_status == "backend_error") {
        error = "backend_error";
        return false;
    }
    json req = {{"nowMs", wallClockMs()}};
    if (read_status == "ok") {
        req["account"] = clk_read;
    }
    const FfiResult decoded = callFfi(registry_decode_clock, req);
    if (!decoded.ok || !decoded.value.contains("recommendedTimestampMs")) {
        error = decoded.error.empty() ? "backend_error" : decoded.error;
        return false;
    }
    ts_out = decoded.value["recommendedTimestampMs"].get<std::uint64_t>();
    return true;
}

bool RegistryService::uploadInlineIdl(const std::string& idl_json,
                                      std::string& cid_out,
                                      std::string& sha256_hex_out,
                                      std::string& error_out) {
    const FfiResult validated = callFfi(registry_parse_idl, {{"rawJson", idl_json}});
    if (!validated.ok || !validated.value.value("available", false)) {
        error_out = "invalid_idl";
        return false;
    }
    if (!storage_.isRunning(opts_.storageProbeTimeoutMs)) {
        error_out = "storage_unavailable";
        return false;
    }
    if (!storage_.ensureSubscriptions()) {
        error_out = "storage_unavailable";
        return false;
    }

    const std::int64_t chunk_size = std::max<std::int64_t>(1, opts_.storageChunkSize);
    const StorageCallResult init_res = storage_.uploadInit("idl.json", chunk_size, 15000);
    if (!init_res.ipcOk || !init_res.success || !init_res.value.is_string()) {
        error_out = "storage_upload_failed";
        return false;
    }
    const std::string session_id = init_res.value.get<std::string>();
    if (session_id.empty()) {
        error_out = "storage_upload_failed";
        return false;
    }

    const std::size_t slice_size = static_cast<std::size_t>(chunk_size);
    for (std::size_t off = 0; off < idl_json.size(); off += slice_size) {
        const std::string slice = idl_json.substr(off, slice_size);
        tracker_.beginUploadChunk(session_id);
        const StorageCallResult chunk_res = storage_.uploadChunk(session_id, slice, 15000);
        if (!chunk_res.ipcOk || !chunk_res.success) {
            tracker_.cancelUpload(session_id);
            storage_.uploadCancel(session_id, 5000);
            error_out = "storage_upload_failed";
            return false;
        }
        const auto ack = tracker_.waitUploadChunk(session_id, opts_.storageUploadChunkTimeout);
        if (!ack.success) {
            storage_.uploadCancel(session_id, 5000);
            error_out = "storage_upload_failed";
            return false;
        }
    }

    const StorageCallResult fin_res = storage_.uploadFinalize(session_id, 15000);
    if (!fin_res.ipcOk || !fin_res.success || !fin_res.value.is_string() ||
        fin_res.value.get<std::string>().empty()) {
        storage_.uploadCancel(session_id, 5000);
        error_out = "storage_upload_failed";
        return false;
    }

    cid_out = fin_res.value.get<std::string>();
    sha256_hex_out = jsonString(validated.value, "sha256Hex");
    return true;
}

json RegistryService::lookupLocalVerification(const std::string& program_id_b58,
                                              const std::string& image_id_hex) const {
    if (program_id_b58.empty() || image_id_hex.empty()) return nullptr;

    std::string store_path = trim(getEnv("LEZ_VERIFIED_STORE"));
    if (store_path.empty()) {
        const std::string xdg = trim(getEnv("XDG_CONFIG_HOME"));
        if (!xdg.empty()) {
            store_path = (std::filesystem::path(xdg) / "lez-registry" / "verified.json").string();
        } else {
            const std::string home = trim(getEnv("HOME"));
            if (home.empty()) return nullptr;
            store_path =
                (std::filesystem::path(home) / ".config" / "lez-registry" / "verified.json")
                    .string();
        }
    }

    std::ifstream in(store_path);
    if (!in.is_open()) return nullptr;
    const json store = json::parse(in, nullptr, false);
    if (!store.is_object()) return nullptr;

    const std::string key = program_id_b58 + ":" + image_id_hex;
    const auto it = store.find(key);
    if (it == store.end() || !it->is_object()) return nullptr;
    return *it;
}

JsonMap RegistryService::configure(const std::string& registry_program_id) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(registry_program_id)) return publicError("bad_request");
        const std::string trimmed = trim(registry_program_id);
        if (trimmed.empty()) return publicError("config_invalid");

        const FfiResult res = callFfi(registry_derive_addresses, {{"registryId", trimmed}});
        if (!res.ok) return publicError("config_invalid");
        const std::string reg_id = jsonString(res.value, "registryId");
        const std::string reg_hex = jsonString(res.value, "registryIdHex");
        if (reg_id.empty() || reg_hex.empty()) return publicError("config_invalid");

        const std::string dir = persistencePath();
        const std::string file = configFilePath();
        if (!writeConfigFileProgramId(dir, file, reg_id)) {
            return publicError("config_persist_failed");
        }

        {
            const std::lock_guard<std::mutex> lock(configMutex_);
            registryId_ = reg_id;
            registryIdHex_ = reg_hex;
            registryIdResolved_ = true;
        }

        JsonMap out = publicOk();
        out["programId"] = reg_id;
        out["programIdHex"] = reg_hex;
        return out;
    });
}

JsonMap RegistryService::programInfo() {
    return guarded([&]() -> JsonMap {
        CachedConfig cfg;
        std::string error;
        if (!ensureConstants(cfg, error)) return publicError(error);
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        const json read = readPublicAccount(cfg.registryIdHex);
        const std::string read_status = jsonString(read, "status");
        if (read_status == "backend_error") return publicError("backend_error");

        bool deployed = false;
        std::string image_id_hex;
        std::string first_segment;
        bool immutable = false;
        if (read_status == "ok") {
            const FfiResult hdr = callFfi(registry_decode_header, {{"account", read}});
            if (!hdr.ok) return publicError(hdr.error.empty() ? "backend_error" : hdr.error);
            if (hdr.value.value("deployed", false) && hdr.value.contains("header")) {
                deployed = true;
                image_id_hex = jsonString(hdr.value["header"], "imageIdHex");
                first_segment = jsonString(hdr.value["header"], "firstSegment");
                immutable = hdr.value["header"].value("immutable", false);
            }
        }

        JsonMap out = publicOk();
        out["programId"] = cfg.registryId;
        out["programIdHex"] = cfg.registryIdHex;
        out["sequencerAddr"] = sequencer_addr;
        out["networkFingerprint"] = sequencer_addr;
        out["deployed"] = deployed;
        out["imageIdHex"] = image_id_hex;
        out["firstSegment"] = first_segment;
        out["immutable"] = immutable;
        out["storageAvailable"] = storage_.isRunning(opts_.storageProbeTimeoutMs);
        return out;
    });
}

JsonMap RegistryService::fetchIdl(const std::string& cid, const std::string& expected_sha256_hex) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(cid) || !isValidUtf8(expected_sha256_hex)) {
            return publicError("bad_request");
        }
        const std::string trimmed_cid = trim(cid);
        const std::string trimmed_sha = trim(expected_sha256_hex);

        JsonMap out = publicOk();
        out["cid"] = trimmed_cid;

        if (trimmed_cid.empty()) {
            out["idl"] = idlUnavailable("missing_cid", "entry has no idl_cid");
            return out;
        }
        if (!storage_.isRunning(opts_.storageProbeTimeoutMs)) {
            out["idl"] = idlUnavailable("storage_unavailable",
                                        "storage_module is not installed or not running");
            return out;
        }
        if (!storage_.ensureSubscriptions()) {
            out["idl"] = idlUnavailable("storage_unavailable",
                                        "storage_module event subscriptions unavailable");
            return out;
        }

        const auto deadline = std::chrono::steady_clock::now() + opts_.storageDownloadTotalBudget;
        DownloadHandle handle = tracker_.beginDownload(trimmed_cid);
        if (handle.isLeader) {
            const auto remaining_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
                                          deadline - std::chrono::steady_clock::now())
                                          .count();
            const int init_timeout_ms = static_cast<int>(std::clamp<std::int64_t>(
                remaining_ms, 500, opts_.storageDownloadInitTimeoutMs));
            const StorageCallResult started =
                storage_.downloadChunks(trimmed_cid, opts_.storageChunkSize, init_timeout_ms);
            if (!started.ipcOk || !started.success) {
                tracker_.cancelDownload(handle);
                const std::string detail = !started.ipcOk
                    ? ("storage_module call failed: " + started.ipcError)
                    : (started.error.empty() ? "downloadChunks failed" : started.error);
                out["idl"] = idlUnavailable("fetch_failed", detail);
                return out;
            }
            if (started.value.is_string() && !started.value.get<std::string>().empty()) {
                handle = tracker_.rebindDownload(handle, started.value.get<std::string>());
            }
        }

        const auto remaining = std::chrono::duration_cast<std::chrono::milliseconds>(
            deadline - std::chrono::steady_clock::now());
        const auto wait_budget =
            remaining > std::chrono::milliseconds(0) ? remaining : std::chrono::milliseconds(0);
        const auto dl = tracker_.waitDownload(handle, wait_budget);

        if (dl.timedOut) {
            if (handle.isLeader) {
                storage_.downloadCancel(handle.sessionId, opts_.storageDownloadCancelTimeoutMs);
            }
            out["idl"] = idlUnavailable("fetch_failed", "storage download timed out");
            return out;
        }
        if (dl.overflowed) {
            if (handle.isLeader) {
                storage_.downloadCancel(handle.sessionId, opts_.storageDownloadCancelTimeoutMs);
            }
            out["idl"] = idlUnavailable("fetch_failed", dl.error);
            return out;
        }
        if (!dl.success) {
            out["idl"] = idlUnavailable("fetch_failed", dl.error);
            return out;
        }

        const FfiResult parsed = callFfi(registry_parse_idl, {
            {"base64Chunks", dl.base64Chunks},
            {"expectedSha256Hex", trimmed_sha},
        });
        out["idl"] = parseIdlEnvelopeFromFfi(parsed);
        return out;
    });
}

JsonMap RegistryService::resolve(const std::string& program_id) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(program_id)) return publicError("bad_request");

        CachedConfig cfg;
        std::string error;
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        const FfiResult derived = callFfi(registry_derive_addresses, {
            {"registryId", cfg.registryIdHex},
            {"programId", program_id},
        });
        if (!derived.ok) return publicError("invalid_program_id");

        const std::string prog_b58 = jsonString(derived.value, "programId");
        const std::string prog_hex = jsonString(derived.value, "programIdHex");
        const std::string dep_hex = jsonString(derived.value, "deployerEntryHex");

        // O(1) read 1: program-loader header
        const json hdr_read = readPublicAccount(prog_hex);
        if (jsonString(hdr_read, "status") == "backend_error") {
            return publicError("backend_error");
        }
        json header_json = nullptr;
        std::string image_id_hex;
        if (jsonString(hdr_read, "status") == "ok") {
            const FfiResult hdr = callFfi(registry_decode_header, {{"account", hdr_read}});
            if (!hdr.ok) return publicError(hdr.error.empty() ? "backend_error" : hdr.error);
            if (hdr.value.value("deployed", false) && hdr.value.contains("header")) {
                header_json = hdr.value["header"];
                image_id_hex = jsonString(header_json, "imageIdHex");
            }
        }

        // O(1) read 2: canonical deployer entry PDA
        const json dep_read = readPublicAccount(dep_hex);
        if (jsonString(dep_read, "status") == "backend_error") {
            return publicError("backend_error");
        }
        json deployer_entry = nullptr;
        if (jsonString(dep_read, "status") == "ok") {
            const FfiResult decoded = callFfi(registry_decode_entry, {
                {"registryId", cfg.registryIdHex},
                {"account", dep_read},
            });
            if (!decoded.ok) {
                return publicError(decoded.error.empty() ? "backend_error" : decoded.error);
            }
            if (jsonString(decoded.value, "state") == "entry" && decoded.value.contains("entry")) {
                deployer_entry = decoded.value["entry"];
            }
        }

        // IDL resolution (graceful degradation on any failure)
        json idl_json = idlUnavailable("no_entry", "no deployer registry entry");
        if (deployer_entry.is_object()) {
            const JsonMap idl_res =
                fetchIdl(jsonString(deployer_entry, "idlCid"),
                         jsonString(deployer_entry, "idlSha256"));
            const auto it = idl_res.find("idl");
            if (it != idl_res.end()) {
                idl_json = *it;
            } else {
                idl_json = idlUnavailable("fetch_failed", "IDL fetch returned no payload");
            }
        }

        JsonMap out = publicOk();
        out["programId"] = prog_b58;
        out["programIdHex"] = prog_hex;
        out["header"] = header_json;
        out["deployerEntry"] = deployer_entry;
        out["localVerification"] = lookupLocalVerification(prog_b58, image_id_hex);
        out["idl"] = std::move(idl_json);
        return out;
    });
}

JsonMap RegistryService::thirdPartyEntries(const std::string& program_id) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(program_id)) return publicError("bad_request");

        CachedConfig cfg;
        std::string error;
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        const FfiResult derived = callFfi(registry_derive_addresses, {
            {"registryId", cfg.registryIdHex},
            {"programId", program_id},
        });
        if (!derived.ok) return publicError("invalid_program_id");

        const std::string prog_b58 = jsonString(derived.value, "programId");
        const std::string prog_hex = jsonString(derived.value, "programIdHex");

        json all_entries;
        if (!listAllEntries(cfg.registryIdHex, all_entries, error)) {
            return publicError(error);
        }

        json third_party = json::array();
        for (const auto& entry : all_entries) {
            if (jsonString(entry, "programIdHex") == prog_hex &&
                jsonString(entry, "kind") == "third_party") {
                third_party.push_back(entry);
            }
        }

        JsonMap out = publicOk();
        out["programId"] = prog_b58;
        out["programIdHex"] = prog_hex;
        out["count"] = third_party.size();
        out["entries"] = std::move(third_party);
        return out;
    });
}

JsonMap RegistryService::getEntry(const std::string& program_id, const std::string& author) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(program_id) || !isValidUtf8(author)) {
            return publicError("bad_request");
        }

        CachedConfig cfg;
        std::string error;
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        json req = {
            {"registryId", cfg.registryIdHex},
            {"programId", program_id},
        };
        const std::string trimmed_author = trim(author);
        if (!trimmed_author.empty()) {
            req["author"] = trimmed_author;
        }
        const FfiResult derived = callFfi(registry_derive_addresses, req);
        if (!derived.ok) return publicError("invalid_account_id");

        const std::string entry_b58 = trimmed_author.empty()
            ? jsonString(derived.value, "deployerEntry")
            : jsonString(derived.value, "thirdPartyEntry");
        const std::string entry_hex = trimmed_author.empty()
            ? jsonString(derived.value, "deployerEntryHex")
            : jsonString(derived.value, "thirdPartyEntryHex");

        const json read = readPublicAccount(entry_hex);
        const std::string read_status = jsonString(read, "status");
        if (read_status == "backend_error") return publicError("backend_error");

        JsonMap out = publicOk();
        out["entryAddress"] = entry_b58;
        out["entryAddressHex"] = entry_hex;
        out["found"] = false;
        out["entry"] = nullptr;

        if (read_status == "ok") {
            const FfiResult decoded = callFfi(registry_decode_entry, {
                {"registryId", cfg.registryIdHex},
                {"account", read},
            });
            if (!decoded.ok) {
                return publicError(decoded.error.empty() ? "backend_error" : decoded.error);
            }
            if (jsonString(decoded.value, "state") == "entry" && decoded.value.contains("entry")) {
                out["found"] = true;
                out["entry"] = decoded.value["entry"];
            }
        }
        return out;
    });
}

JsonMap RegistryService::list() {
    return guarded([&]() -> JsonMap {
        CachedConfig cfg;
        std::string error;
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        json entries;
        if (!listAllEntries(cfg.registryIdHex, entries, error)) {
            return publicError(error);
        }

        JsonMap out = publicOk();
        out["count"] = entries.size();
        out["entries"] = std::move(entries);
        return out;
    });
}

JsonMap RegistryService::search(const std::string& query,
                                const std::string& author,
                                const std::string& tag) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(query) || !isValidUtf8(author) || !isValidUtf8(tag)) {
            return publicError("bad_request");
        }

        CachedConfig cfg;
        std::string error;
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        json entries;
        if (!listAllEntries(cfg.registryIdHex, entries, error)) {
            return publicError(error);
        }

        const FfiResult filtered = callFfi(registry_search_entries, {
            {"entries", entries},
            {"text", query},
            {"author", author},
            {"tag", tag},
        });
        if (!filtered.ok) {
            return publicError(filtered.error.empty() ? "backend_error" : filtered.error);
        }
        json matches = filtered.value.value("entries", json::array());
        JsonMap out = publicOk();
        out["count"] = matches.size();
        out["entries"] = std::move(matches);
        return out;
    });
}

JsonMap RegistryService::registerEntry(const std::string& request_json,
                                       const std::string& fee_payer_id) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(request_json) || !isValidUtf8(fee_payer_id)) {
            return publicError("bad_request");
        }

        CachedConfig cfg;
        std::string error;
        if (!ensureConstants(cfg, error)) return publicError(error);
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        const json req = json::parse(request_json, nullptr, false);
        if (!req.is_object()) return publicError("bad_request");

        const std::string program_id = jsonString(req, "programId");
        const std::string signer = jsonString(req, "signer");
        if (program_id.empty() || signer.empty()) return publicError("invalid_account_id");
        if (!req.contains("fields") || !req["fields"].is_object()) {
            return publicError("invalid_fields");
        }
        json fields = req["fields"];

        std::string idl_json;
        if (!readOptionalString(req, "idlJson", idl_json)) return publicError("bad_request");
        if (!idl_json.empty() && !jsonString(fields, "idlCid").empty()) {
            return publicError("bad_request");
        }

        bool authorize_signer = true;
        if (!readOptionalBool(req, "authorizeSigner", true, authorize_signer)) {
            return publicError("bad_request");
        }
        bool has_initial_slot = false;
        std::uint64_t initial_slot = 0;
        if (!readOptionalU64(req, "initialSlot", has_initial_slot, initial_slot)) {
            return publicError("bad_request");
        }

        const std::string payer_hex = normalizeAccountHex(fee_payer_id);
        if (payer_hex.empty()) return publicError("invalid_fee_payer");

        // Dry-validate request and fields via registry_ffi BEFORE any storage upload.
        const FfiResult pre_plan = callFfi(registry_plan_register, {
            {"registryId", cfg.registryIdHex},
            {"programId", program_id},
            {"signer", signer},
            {"slot", has_initial_slot ? initial_slot : std::uint64_t{0}},
            {"ts", std::uint64_t{1}},
            {"authorizeSigner", authorize_signer},
            {"fields", fields},
        });
        if (!pre_plan.ok) {
            return publicError(pre_plan.error.empty() ? "backend_error" : pre_plan.error);
        }
        TransactionPlan pre_tx;
        if (!parseTransactionPlan(pre_plan.value, cfg.registryIdHex, pre_tx)) {
            return publicError("backend_error");
        }
        if (!payerAllowed(pre_tx, payer_hex)) {
            return publicError("invalid_fee_payer");
        }

        if (!idl_json.empty()) {
            std::string uploaded_cid;
            std::string uploaded_sha;
            if (!uploadInlineIdl(idl_json, uploaded_cid, uploaded_sha, error)) {
                return publicError(error);
            }
            fields["idlCid"] = uploaded_cid;
            fields["idlSha256"] = uploaded_sha;
        }

        std::uint64_t slot = initial_slot;
        if (!has_initial_slot) {
            if (!findNextEmptySlot(cfg.registryIdHex, 0, slot, error)) {
                return publicError(error);
            }
        }

        for (int attempt = 0; attempt < 2; ++attempt) {
            std::uint64_t ts = 0;
            if (!readRecommendedTimestamp(cfg.clockHex, ts, error)) {
                return publicError(error);
            }

            const FfiResult planned = callFfi(registry_plan_register, {
                {"registryId", cfg.registryIdHex},
                {"programId", program_id},
                {"signer", signer},
                {"slot", slot},
                {"ts", ts},
                {"authorizeSigner", authorize_signer},
                {"fields", fields},
            });
            if (!planned.ok) {
                return publicError(planned.error.empty() ? "backend_error" : planned.error);
            }

            TransactionPlan tx;
            if (!parseTransactionPlan(planned.value, cfg.registryIdHex, tx)) {
                return publicError("backend_error");
            }
            if (!payerAllowed(tx, payer_hex)) {
                return publicError("invalid_fee_payer");
            }

            std::string raw;
            std::string ipc_error;
            if (!lezCore_.sendGenericPublicTransaction(
                    tx.accountIds,
                    static_cast<std::uint32_t>(tx.rootMention),
                    tx.signingRequirements,
                    tx.message,
                    payer_hex,
                    tx.actorPrograms,
                    raw,
                    ipc_error)) {
                REGISTRY_TRACE("lez_core send_generic_public_transaction failed: " << ipc_error);
                return publicError("wallet_submission_failed");
            }
            const json reply = json::parse(raw, nullptr, false);
            if (!reply.is_object()) return publicError("wallet_submission_failed");
            const std::string tx_hash = jsonString(reply, "tx_hash");
            if (reply.value("success", false) && !tx_hash.empty()) {
                JsonMap out = publicOk();
                out["transactionId"] = tx_hash;
                out["entryAddress"] = jsonString(planned.value, "entryAddress");
                out["entryAddressHex"] = jsonString(planned.value, "entryAddressHex");
                out["slot"] = slot;
                out["kind"] = jsonString(planned.value, "kind");
                out["ts"] = ts;
                out["retriedSlotRace"] = attempt > 0;
                return out;
            }

            const std::string reason = jsonString(reply, "error");
            bool retry_slot_race = false;
            if (attempt == 0) {
                if (reason.find("slot already occupied") != std::string::npos) {
                    retry_slot_race = true;
                } else {
                    const std::string slot_hex = jsonString(planned.value, "slotAddressHex");
                    const std::string entry_hex = jsonString(planned.value, "entryAddressHex");
                    const json slot_read = readPublicAccount(slot_hex);
                    const json entry_read = readPublicAccount(entry_hex);
                    bool slot_occupied = false;
                    bool entry_exists = false;
                    if (jsonString(slot_read, "status") == "ok") {
                        const FfiResult sdec = callFfi(registry_decode_slot, {
                            {"registryId", cfg.registryIdHex},
                            {"account", slot_read},
                        });
                        slot_occupied = sdec.ok && jsonString(sdec.value, "state") == "slot";
                    }
                    if (jsonString(entry_read, "status") == "ok") {
                        const FfiResult edec = callFfi(registry_decode_entry, {
                            {"registryId", cfg.registryIdHex},
                            {"account", entry_read},
                        });
                        entry_exists = edec.ok && jsonString(edec.value, "state") == "entry";
                    }
                    retry_slot_race = slot_occupied && !entry_exists;
                }
            }

            if (retry_slot_race) {
                if (slot == std::numeric_limits<std::uint64_t>::max() ||
                    slot + 1 >= MAX_SLOT_SCAN) {
                    return publicError("no_empty_slot");
                }
                if (!findNextEmptySlot(cfg.registryIdHex, slot + 1, slot, error)) {
                    return publicError(error);
                }
                continue;
            }

            JsonMap out = publicError("transaction_refused");
            out["reason"] = reason;
            return out;
        }

        return publicError("transaction_refused");
    });
}

JsonMap RegistryService::update(const std::string& request_json,
                                const std::string& fee_payer_id) {
    return guarded([&]() -> JsonMap {
        if (!isValidUtf8(request_json) || !isValidUtf8(fee_payer_id)) {
            return publicError("bad_request");
        }

        CachedConfig cfg;
        std::string error;
        if (!ensureConstants(cfg, error)) return publicError(error);
        if (!ensureRegistryProgram(cfg, error)) return publicError(error);

        std::string sequencer_addr;
        if (!ensureLezCoreReady(sequencer_addr, error)) return publicError(error);

        const json req = json::parse(request_json, nullptr, false);
        if (!req.is_object()) return publicError("bad_request");

        const std::string program_id = jsonString(req, "programId");
        const std::string signer = jsonString(req, "signer");
        if (program_id.empty() || signer.empty()) return publicError("invalid_account_id");
        if (!req.contains("fields") || !req["fields"].is_object()) {
            return publicError("invalid_fields");
        }
        json fields = req["fields"];

        std::string idl_json;
        if (!readOptionalString(req, "idlJson", idl_json)) return publicError("bad_request");

        const std::string payer_hex = normalizeAccountHex(fee_payer_id);
        if (payer_hex.empty()) return publicError("invalid_fee_payer");

        // Dry-validate request and fields via registry_ffi BEFORE any storage upload.
        const FfiResult pre_plan = callFfi(registry_plan_update, {
            {"registryId", cfg.registryIdHex},
            {"programId", program_id},
            {"signer", signer},
            {"ts", std::uint64_t{1}},
            {"fields", fields},
        });
        if (!pre_plan.ok) {
            return publicError(pre_plan.error.empty() ? "backend_error" : pre_plan.error);
        }
        TransactionPlan pre_tx;
        if (!parseTransactionPlan(pre_plan.value, cfg.registryIdHex, pre_tx)) {
            return publicError("backend_error");
        }
        if (!payerAllowed(pre_tx, payer_hex)) {
            return publicError("invalid_fee_payer");
        }

        // In update(), an explicit inline `idlJson` always replaces any prior `idlCid`.
        if (!idl_json.empty()) {
            std::string uploaded_cid;
            std::string uploaded_sha;
            if (!uploadInlineIdl(idl_json, uploaded_cid, uploaded_sha, error)) {
                return publicError(error);
            }
            fields["idlCid"] = uploaded_cid;
            fields["idlSha256"] = uploaded_sha;
        }

        std::uint64_t ts = 0;
        if (!readRecommendedTimestamp(cfg.clockHex, ts, error)) {
            return publicError(error);
        }

        const FfiResult planned = callFfi(registry_plan_update, {
            {"registryId", cfg.registryIdHex},
            {"programId", program_id},
            {"signer", signer},
            {"ts", ts},
            {"fields", fields},
        });
        if (!planned.ok) {
            return publicError(planned.error.empty() ? "backend_error" : planned.error);
        }

        TransactionPlan tx;
        if (!parseTransactionPlan(planned.value, cfg.registryIdHex, tx)) {
            return publicError("backend_error");
        }
        if (!payerAllowed(tx, payer_hex)) {
            return publicError("invalid_fee_payer");
        }

        std::string raw;
        std::string ipc_error;
        if (!lezCore_.sendGenericPublicTransaction(
                tx.accountIds,
                static_cast<std::uint32_t>(tx.rootMention),
                tx.signingRequirements,
                tx.message,
                payer_hex,
                tx.actorPrograms,
                raw,
                ipc_error)) {
            REGISTRY_TRACE("lez_core send_generic_public_transaction failed: " << ipc_error);
            return publicError("wallet_submission_failed");
        }
        const json reply = json::parse(raw, nullptr, false);
        if (!reply.is_object()) return publicError("wallet_submission_failed");
        const std::string tx_hash = jsonString(reply, "tx_hash");
        if (!reply.value("success", false) || tx_hash.empty()) {
            JsonMap out = publicError("transaction_refused");
            out["reason"] = jsonString(reply, "error");
            return out;
        }

        JsonMap out = publicOk();
        out["transactionId"] = tx_hash;
        out["entryAddress"] = jsonString(planned.value, "entryAddress");
        out["entryAddressHex"] = jsonString(planned.value, "entryAddressHex");
        out["kind"] = jsonString(planned.value, "kind");
        out["ts"] = ts;
        return out;
    });
}

}  // namespace registry_module::detail
