// Unit tests covering `RegistryService` configuration, resolution, search, IDL fallback, and transaction flows.

#include "registry_service.h"

#include <atomic>
#include <chrono>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <map>
#include <memory>
#include <string>
#include <thread>
#include <utility>
#include <vector>

#include <logos_test.h>
#include <nlohmann/json.hpp>

extern "C" {
#include "registry_ffi.h"
}

namespace {

using json = nlohmann::json;
using registry_module::detail::ILezCoreBackend;
using registry_module::detail::IStorageBackend;
using registry_module::detail::RegistryService;
using registry_module::detail::RegistryServiceOptions;
using registry_module::detail::StorageCallResult;
using registry_module::detail::StorageSessionTracker;

const std::string REG_HEX = std::string(64, '9');
const std::string PROG_HEX = std::string(64, '1');
const std::string TP_HEX = std::string(64, '2');
const std::string PAYER_HEX = std::string(64, 'a');
const std::string IMG_HEX = std::string(64, '7');
const std::string VALID_IDL_JSON = R"({"version":"2","name":"demo","messages":[],"types":[]})";

std::string callFfiStr(char* (*op)(const char*), const json& req) {
    const std::string payload = req.dump();
    std::unique_ptr<char, decltype(&registry_free)> resp(op(payload.c_str()), &registry_free);
    return resp ? std::string(resp.get()) : std::string();
}

json derive(const json& req) {
    return json::parse(callFfiStr(registry_derive_addresses, req))["value"];
}

json constants() {
    return json::parse(callFfiStr(registry_constants, json::object()))["value"];
}

std::string bytesToHex(const std::vector<std::uint8_t>& bytes) {
    static constexpr char kHex[] = "0123456789abcdef";
    std::string out;
    out.reserve(bytes.size() * 2);
    for (std::uint8_t b : bytes) {
        out.push_back(kHex[(b >> 4) & 0xF]);
        out.push_back(kHex[b & 0xF]);
    }
    return out;
}

std::vector<std::uint8_t> hexToBytes(const std::string& hex) {
    auto nibble = [](char c) -> std::uint8_t {
        if (c >= '0' && c <= '9') return static_cast<std::uint8_t>(c - '0');
        if (c >= 'a' && c <= 'f') return static_cast<std::uint8_t>(10 + c - 'a');
        if (c >= 'A' && c <= 'F') return static_cast<std::uint8_t>(10 + c - 'A');
        return 0;
    };
    std::vector<std::uint8_t> out;
    out.reserve(hex.size() / 2);
    for (std::size_t i = 0; i + 1 < hex.size(); i += 2) {
        out.push_back(static_cast<std::uint8_t>((nibble(hex[i]) << 4) | nibble(hex[i + 1])));
    }
    return out;
}

void appendU32Le(std::vector<std::uint8_t>& out, std::uint32_t v) {
    for (int i = 0; i < 4; ++i) out.push_back(static_cast<std::uint8_t>((v >> (i * 8)) & 0xFF));
}

void appendU64Le(std::vector<std::uint8_t>& out, std::uint64_t v) {
    for (int i = 0; i < 8; ++i) out.push_back(static_cast<std::uint8_t>((v >> (i * 8)) & 0xFF));
}

void appendBorshString(std::vector<std::uint8_t>& out, const std::string& s) {
    appendU32Le(out, static_cast<std::uint32_t>(s.size()));
    out.insert(out.end(), s.begin(), s.end());
}

void appendBytes32(std::vector<std::uint8_t>& out, const std::string& hex) {
    const auto bytes = hexToBytes(hex);
    out.insert(out.end(), bytes.begin(), bytes.end());
}

std::string makeHeaderStateHex(const std::string& image_id_hex, bool immutable) {
    std::vector<std::uint8_t> b;
    b.push_back(0);  // LoaderEntry::Header
    appendBytes32(b, image_id_hex);
    appendBytes32(b, std::string(64, '5'));  // first segment
    b.push_back(immutable ? 1 : 0);
    return bytesToHex(b);
}

std::string makeSlotStateHex(const std::string& entry_hex) {
    std::vector<std::uint8_t> b;
    b.push_back(1);  // RegistryState::Slot
    appendBytes32(b, entry_hex);
    return bytesToHex(b);
}

std::string makeEntryStateHex(const std::string& program_hex,
                              const std::string& author_hex,
                              bool third_party,
                              const std::string& name,
                              const std::string& idl_cid,
                              const std::string& idl_sha_hex,
                              const std::vector<std::string>& tags,
                              std::uint64_t slot) {
    std::vector<std::uint8_t> b;
    b.push_back(0);  // RegistryState::Entry
    appendBytes32(b, program_hex);
    appendBytes32(b, author_hex);
    b.push_back(third_party ? 1 : 0);
    appendBorshString(b, name);
    appendBorshString(b, "0.1.0");
    appendBorshString(b, third_party ? "Bob" : "Alice");
    appendBorshString(b, "desc");
    appendU32Le(b, static_cast<std::uint32_t>(tags.size()));
    for (const auto& t : tags) appendBorshString(b, t);
    appendBorshString(b, idl_cid);
    appendBytes32(b, idl_sha_hex.empty() ? std::string(64, '0') : idl_sha_hex);
    appendBorshString(b, "");
    appendBorshString(b, "");
    appendBorshString(b, "");
    appendBorshString(b, "");
    appendBorshString(b, "");
    appendBorshString(b, "");
    appendBytes32(b, std::string(64, '0'));
    appendU64Le(b, 1000);
    appendU64Le(b, 1000);
    appendU64Le(b, slot);
    return bytesToHex(b);
}

std::string makeAccountJson(const std::string& program_hex, const std::string& data_hex) {
    return json{
        {"nonce", "1"},
        {"actor_states", {{{"program", program_hex}, {"data", data_hex}}}},
    }.dump();
}

json sampleFields(const std::string& idl_cid = "") {
    return {
        {"name", "demo"},
        {"version", "0.1.0"},
        {"authorName", "Alice"},
        {"description", "desc"},
        {"tags", json::array({"defi"})},
        {"idlCid", idl_cid},
        {"idlSha256", ""},
        {"codeCid", ""},
        {"sourceUrl", ""},
        {"commit", ""},
        {"build", {{"dockerTag", ""}, {"manifestPath", ""}, {"binName", ""}}},
        {"claimedImageId", ""},
    };
}

std::string base64Encode(const std::string& input) {
    static constexpr char kTbl[] =
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    std::string out;
    int val = 0;
    int valb = -6;
    for (unsigned char c : input) {
        val = (val << 8) + c;
        valb += 8;
        while (valb >= 0) {
            out.push_back(kTbl[(val >> valb) & 0x3F]);
            valb -= 6;
        }
    }
    if (valb > -6) out.push_back(kTbl[((val << 8) >> (valb + 8)) & 0x3F]);
    while (out.size() % 4) out.push_back('=');
    return out;
}

class TempDir {
public:
    explicit TempDir(const std::string& label) {
        const auto ns = std::chrono::steady_clock::now().time_since_epoch().count();
        path = std::filesystem::temp_directory_path() /
               ("lez_reg_mod_test_" + label + "_" + std::to_string(ns));
        std::filesystem::create_directories(path);
    }
    ~TempDir() {
        std::error_code ec;
        std::filesystem::remove_all(path, ec);
    }
    std::filesystem::path path;
};

class FakeLezCore final : public ILezCoreBackend {
public:
    std::string sequencerAddr = "http://127.0.0.1:3040";
    std::map<std::string, std::string> accounts;
    int accountReads = 0;
    int txCalls = 0;
    std::vector<std::string> txReplies;
    std::vector<std::vector<std::uint8_t>> lastMessages;

    bool getSequencerAddr(std::string& addr_out, std::string&) override {
        addr_out = sequencerAddr;
        return true;
    }

    bool getAccountPublic(const std::string& account_id_hex,
                          std::string& raw_out,
                          std::string&) override {
        ++accountReads;
        const auto it = accounts.find(account_id_hex);
        raw_out = it == accounts.end() ? std::string() : it->second;
        return true;
    }

    bool sendGenericPublicTransaction(
        const std::vector<std::string>&,
        std::uint32_t,
        const std::vector<bool>&,
        const std::vector<std::uint8_t>& message,
        const std::string&,
        const std::vector<std::string>&,
        std::string& raw_reply_out,
        std::string&) override {
        lastMessages.push_back(message);
        const std::size_t idx = static_cast<std::size_t>(txCalls++);
        if (idx < txReplies.size()) {
            raw_reply_out = txReplies[idx];
        } else {
            raw_reply_out = json{{"success", true}, {"tx_hash", std::string(64, 'f')}}.dump();
        }
        return true;
    }
};

class FakeStorage final : public IStorageBackend {
public:
    explicit FakeStorage(StorageSessionTracker& tracker) : tracker_(tracker) {}

    bool running = true;
    bool subOk = true;
    bool finalizeOk = true;
    bool hangDownload = false;
    bool overflowDownload = false;
    std::string downloadPayload = VALID_IDL_JSON;
    std::atomic<int> downloadCancels{0};
    std::atomic<int> uploadInits{0};
    std::atomic<int> uploadCancels{0};
    std::vector<std::string> uploadedChunks;

    bool isRunning(int) override { return running; }
    bool ensureSubscriptions() override { return subOk; }

    StorageCallResult downloadChunks(const std::string& cid, std::int64_t, int) override {
        StorageCallResult r;
        r.success = true;
        r.value = cid;
        if (!hangDownload) {
            std::thread([this, cid]() {
                std::this_thread::sleep_for(std::chrono::milliseconds(5));
                if (overflowDownload) {
                    tracker_.onDownloadProgress(json{
                        {"success", true},
                        {"sessionId", cid},
                        {"chunk", std::string(1024, 'A')},
                    }.dump());
                } else {
                    tracker_.onDownloadProgress(json{
                        {"success", true},
                        {"sessionId", cid},
                        {"chunk", base64Encode(downloadPayload)},
                    }.dump());
                    tracker_.onDownloadDone(json{
                        {"success", true},
                        {"sessionId", cid},
                    }.dump());
                }
            }).detach();
        }
        return r;
    }

    void downloadCancel(const std::string&, int) override { ++downloadCancels; }

    StorageCallResult uploadInit(const std::string&, std::int64_t, int) override {
        ++uploadInits;
        uploadedChunks.clear();
        StorageCallResult r;
        r.success = true;
        r.value = "ul-session-1";
        return r;
    }

    StorageCallResult uploadChunk(const std::string& session_id,
                                  const std::string& data,
                                  int) override {
        uploadedChunks.push_back(data);
        std::thread([this, session_id, bytes = static_cast<std::int64_t>(data.size())]() {
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
            tracker_.onUploadProgress(json{
                {"success", true},
                {"sessionId", session_id},
                {"bytes", bytes},
            }.dump());
        }).detach();
        StorageCallResult r;
        r.success = true;
        return r;
    }

    StorageCallResult uploadFinalize(const std::string&, int) override {
        StorageCallResult r;
        if (finalizeOk) {
            r.success = true;
            r.value = "cid-uploaded-idl";
        } else {
            r.success = false;
            r.error = "finalize boom";
        }
        return r;
    }

    void uploadCancel(const std::string&, int) override { ++uploadCancels; }

private:
    StorageSessionTracker& tracker_;
};

RegistryServiceOptions fastOpts() {
    RegistryServiceOptions o;
    o.storageDownloadInitTimeoutMs = 200;
    o.storageDownloadTotalBudget = std::chrono::milliseconds(150);
    o.storageDownloadCancelTimeoutMs = 100;
    o.storageUploadChunkTimeout = std::chrono::milliseconds(500);
    return o;
}

}  // namespace

LOGOS_TEST(service_config_missing_and_configure_persists_to_disk) {
    TempDir dir("cfg");
    StorageSessionTracker tracker;
    FakeLezCore lez;
    FakeStorage storage(tracker);
    auto no_env = [](const char*) { return std::string(); };
    auto persist = [&]() { return dir.path.string(); };

    RegistryService svc1(lez, storage, tracker, persist, no_env, fastOpts());
    LOGOS_ASSERT_EQ(svc1.programInfo()["error"].get<std::string>(), std::string("config_missing"));

    const auto cfg_res = svc1.configure(REG_HEX);
    LOGOS_ASSERT_EQ(cfg_res["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(cfg_res["programIdHex"].get<std::string>(), REG_HEX);

    // New service instance loads persisted config without LEZ_REGISTRY_PROGRAM_ID env var.
    RegistryService svc2(lez, storage, tracker, persist, no_env, fastOpts());
    const auto info = svc2.programInfo();
    LOGOS_ASSERT_EQ(info["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(info["programIdHex"].get<std::string>(), REG_HEX);
}

LOGOS_TEST(service_detects_wallet_not_ready_instead_of_not_found) {
    TempDir dir("ready");
    StorageSessionTracker tracker;
    FakeLezCore lez;
    lez.sequencerAddr.clear();
    FakeStorage storage(tracker);
    auto env = [](const char* k) {
        return std::string(k) == "LEZ_REGISTRY_PROGRAM_ID" ? REG_HEX : std::string();
    };
    RegistryService svc(lez, storage, tracker, [&]() { return dir.path.string(); }, env, fastOpts());

    LOGOS_ASSERT_EQ(svc.programInfo()["error"].get<std::string>(), std::string("wallet_not_ready"));
    LOGOS_ASSERT_EQ(svc.resolve(PROG_HEX)["error"].get<std::string>(), std::string("wallet_not_ready"));
    LOGOS_ASSERT_EQ(svc.list()["error"].get<std::string>(), std::string("wallet_not_ready"));
    LOGOS_ASSERT_EQ(svc.getEntry(PROG_HEX, "")["error"].get<std::string>(), std::string("wallet_not_ready"));
}

LOGOS_TEST(service_program_info_reports_sequencer_and_header) {
    StorageSessionTracker tracker;
    FakeLezCore lez;
    FakeStorage storage(tracker);
    const auto c = constants();
    lez.accounts[REG_HEX] = makeAccountJson(
        c["programLoaderIdHex"].get<std::string>(),
        makeHeaderStateHex(IMG_HEX, true));
    auto env = [](const char* k) {
        return std::string(k) == "LEZ_REGISTRY_PROGRAM_ID" ? REG_HEX : std::string();
    };

    RegistryService svc(lez, storage, tracker, {}, env, fastOpts());
    const auto info = svc.programInfo();
    LOGOS_ASSERT_EQ(info["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(info["networkFingerprint"].get<std::string>(), lez.sequencerAddr);
    LOGOS_ASSERT_EQ(info["sequencerAddr"].get<std::string>(), lez.sequencerAddr);
    LOGOS_ASSERT_TRUE(info["deployed"].get<bool>());
    LOGOS_ASSERT_TRUE(info["immutable"].get<bool>());
    LOGOS_ASSERT_EQ(info["imageIdHex"].get<std::string>(), IMG_HEX);
    LOGOS_ASSERT_TRUE(info["storageAvailable"].get<bool>());
}

LOGOS_TEST(service_resolve_is_o1_surfaces_local_verification_and_third_party) {
    TempDir dir("resolve");
    StorageSessionTracker tracker;
    FakeLezCore lez;
    FakeStorage storage(tracker);
    const auto c = constants();
    const auto d = derive({{"registryId", REG_HEX}, {"programId", PROG_HEX}, {"author", TP_HEX}});
    const std::string prog_b58 = d["programId"].get<std::string>();
    const std::string dep_hex = d["deployerEntryHex"].get<std::string>();
    const std::string tp_entry_hex = d["thirdPartyEntryHex"].get<std::string>();

    lez.accounts[PROG_HEX] = makeAccountJson(
        c["programLoaderIdHex"].get<std::string>(),
        makeHeaderStateHex(IMG_HEX, false));
    lez.accounts[dep_hex] = makeAccountJson(
        REG_HEX, makeEntryStateHex(PROG_HEX, PROG_HEX, false, "core", "cid-idl", "", {"defi"}, 0));
    lez.accounts[tp_entry_hex] = makeAccountJson(
        REG_HEX, makeEntryStateHex(PROG_HEX, TP_HEX, true, "community", "", "", {"audit"}, 1));

    for (int slot = 0; slot < 5; ++slot) {
        const auto s = derive({{"registryId", REG_HEX}, {"slot", slot}});
        const std::string target = (slot == 0) ? dep_hex : tp_entry_hex;
        lez.accounts[s["slotAddressHex"].get<std::string>()] =
            makeAccountJson(REG_HEX, makeSlotStateHex(target));
    }

    const auto verified_path = dir.path / "verified.json";
    {
        std::ofstream out(verified_path);
        out << json{{prog_b58 + ":" + IMG_HEX,
                     {{"program_id", prog_b58}, {"image_id", IMG_HEX}, {"immutable", false}}}}
                   .dump();
    }

    auto env = [&](const char* k) {
        if (std::string(k) == "LEZ_REGISTRY_PROGRAM_ID") return REG_HEX;
        if (std::string(k) == "LEZ_VERIFIED_STORE") return verified_path.string();
        return std::string();
    };
    RegistryService svc(lez, storage, tracker, {}, env, fastOpts());

    lez.accountReads = 0;
    const auto resolved = svc.resolve(PROG_HEX);
    LOGOS_ASSERT_EQ(resolved["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(lez.accountReads, 2);  // O(1): header + deployer PDA only!
    LOGOS_ASSERT_EQ(resolved["localVerification"]["image_id"].get<std::string>(), IMG_HEX);
    LOGOS_ASSERT_EQ(resolved["idl"]["status"].get<std::string>(), std::string("available"));
    LOGOS_ASSERT_FALSE(resolved.contains("thirdPartyEntries"));

    const auto tp = svc.thirdPartyEntries(PROG_HEX);
    LOGOS_ASSERT_EQ(tp["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_TRUE(tp["count"].get<int>() >= 1);

    const auto bad_hash = svc.fetchIdl("cid-idl", "not-a-hash");
    LOGOS_ASSERT_EQ(bad_hash["idl"]["status"].get<std::string>(), std::string("unavailable"));
    LOGOS_ASSERT_EQ(bad_hash["idl"]["reason"]["kind"].get<std::string>(), std::string("invalid_hash"));
}

LOGOS_TEST(service_resolve_degrades_on_storage_timeout_and_overflow) {
    StorageSessionTracker tracker(64);
    FakeLezCore lez;
    FakeStorage storage(tracker);
    auto env = [](const char* k) {
        return std::string(k) == "LEZ_REGISTRY_PROGRAM_ID" ? REG_HEX : std::string();
    };
    RegistryService svc(lez, storage, tracker, {}, env, fastOpts());

    storage.hangDownload = true;
    const auto timed_out = svc.fetchIdl("slow-cid", "");
    LOGOS_ASSERT_EQ(timed_out["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(timed_out["idl"]["status"].get<std::string>(), std::string("unavailable"));
    LOGOS_ASSERT_EQ(storage.downloadCancels.load(), 1);

    storage.hangDownload = false;
    storage.overflowDownload = true;
    const auto overflow = svc.fetchIdl("big-cid", "");
    LOGOS_ASSERT_EQ(overflow["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(overflow["idl"]["status"].get<std::string>(), std::string("unavailable"));
    LOGOS_ASSERT_EQ(overflow["idl"]["reason"]["detail"].get<std::string>(),
                    std::string("storage_download_too_large"));
    LOGOS_ASSERT_EQ(storage.downloadCancels.load(), 2);
}

LOGOS_TEST(service_register_validates_chunks_idl_cancels_and_retries_slot_race) {
    StorageSessionTracker tracker;
    FakeLezCore lez;
    FakeStorage storage(tracker);
    auto env = [](const char* k) {
        return std::string(k) == "LEZ_REGISTRY_PROGRAM_ID" ? REG_HEX : std::string();
    };
    auto opts = fastOpts();
    opts.storageChunkSize = 20;  // Force multi-chunk upload for VALID_IDL_JSON
    RegistryService svc(lez, storage, tracker, {}, env, opts);

    // Wrong-typed authorizeSigner / initialSlot -> bad_request with zero uploads
    const auto bad_type = svc.registerEntry(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"authorizeSigner", "yes"},
            {"idlJson", VALID_IDL_JSON},
            {"fields", sampleFields()},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(bad_type["error"].get<std::string>(), std::string("bad_request"));
    LOGOS_ASSERT_EQ(storage.uploadInits.load(), 0);

    // Conflicting idlJson + fields.idlCid -> bad_request with zero uploads
    const auto conflict = svc.registerEntry(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"idlJson", VALID_IDL_JSON},
            {"fields", sampleFields("existing-cid")},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(conflict["error"].get<std::string>(), std::string("bad_request"));
    LOGOS_ASSERT_EQ(storage.uploadInits.load(), 0);

    // Invalid fields -> rejected BEFORE upload
    auto bad_fields = sampleFields();
    bad_fields["name"] = "   ";
    const auto invalid = svc.registerEntry(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"idlJson", VALID_IDL_JSON},
            {"fields", bad_fields},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(invalid["error"].get<std::string>(), std::string("invalid_fields"));
    LOGOS_ASSERT_EQ(storage.uploadInits.load(), 0);

    // uploadFinalize failure triggers uploadCancel
    storage.finalizeOk = false;
    const auto fin_fail = svc.registerEntry(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"idlJson", VALID_IDL_JSON},
            {"fields", sampleFields()},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(fin_fail["error"].get<std::string>(), std::string("storage_upload_failed"));
    LOGOS_ASSERT_TRUE(storage.uploadedChunks.size() >= 2);
    LOGOS_ASSERT_EQ(storage.uploadCancels.load(), 1);

    // Slot-race retry against opaque lez_core FFI error (slot 0 occupied, entry PDA empty)
    storage.finalizeOk = true;
    const auto slot0 = derive({{"registryId", REG_HEX}, {"slot", 0}});
    lez.accounts[slot0["slotAddressHex"].get<std::string>()] =
        makeAccountJson(REG_HEX, makeSlotStateHex(std::string(64, 'e')));
    lez.txReplies = {
        json{{"success", false}, {"error", "send_generic_public_transaction: wallet FFI error 5"}}.dump(),
        json{{"success", true}, {"tx_hash", std::string(64, 'd')}}.dump(),
    };
    const auto reg_ok = svc.registerEntry(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"initialSlot", 0},
            {"idlJson", VALID_IDL_JSON},
            {"fields", sampleFields()},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(reg_ok["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_TRUE(reg_ok["retriedSlotRace"].get<bool>());
    LOGOS_ASSERT_EQ(reg_ok["slot"].get<std::uint64_t>(), std::uint64_t{1});

    // When entry PDA already exists, do NOT retry slot race
    const auto dep = derive({{"registryId", REG_HEX}, {"programId", PROG_HEX}});
    lez.accounts[dep["deployerEntryHex"].get<std::string>()] =
        makeAccountJson(REG_HEX, makeEntryStateHex(PROG_HEX, PROG_HEX, false, "dup", "", "", {}, 0));
    lez.txCalls = 0;
    lez.txReplies = {
        json{{"success", false}, {"error", "send_generic_public_transaction: wallet FFI error 5"}}.dump(),
    };
    const auto dup = svc.registerEntry(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"initialSlot", 0},
            {"fields", sampleFields()},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(dup["error"].get<std::string>(), std::string("transaction_refused"));
    LOGOS_ASSERT_EQ(lez.txCalls, 1);
}

LOGOS_TEST(service_update_replaces_old_idl_cid_when_idl_json_given) {
    StorageSessionTracker tracker;
    FakeLezCore lez;
    FakeStorage storage(tracker);
    auto env = [](const char* k) {
        return std::string(k) == "LEZ_REGISTRY_PROGRAM_ID" ? REG_HEX : std::string();
    };
    RegistryService svc(lez, storage, tracker, {}, env, fastOpts());

    const auto res = svc.update(
        json{
            {"programId", PROG_HEX},
            {"signer", PROG_HEX},
            {"idlJson", VALID_IDL_JSON},
            {"fields", sampleFields("old-cid-should-be-replaced")},
        }.dump(),
        PAYER_HEX);
    LOGOS_ASSERT_EQ(res["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(storage.uploadInits.load(), 1);
    LOGOS_ASSERT_EQ(lez.txCalls, 1);
    // Ensure the new uploaded CID (not the old one) was serialized into the Borsh message.
    const std::string msg_str(lez.lastMessages[0].begin(), lez.lastMessages[0].end());
    LOGOS_ASSERT_TRUE(msg_str.find("cid-uploaded-idl") != std::string::npos);
    LOGOS_ASSERT_TRUE(msg_str.find("old-cid-should-be-replaced") == std::string::npos);
}

LOGOS_TEST(service_list_search_and_corrupt_entry_propagation) {
    StorageSessionTracker tracker;
    FakeLezCore lez;
    FakeStorage storage(tracker);
    const auto d = derive({{"registryId", REG_HEX}, {"programId", PROG_HEX}});
    const std::string dep_hex = d["deployerEntryHex"].get<std::string>();
    const auto slot0 = derive({{"registryId", REG_HEX}, {"slot", 0}});
    lez.accounts[slot0["slotAddressHex"].get<std::string>()] =
        makeAccountJson(REG_HEX, makeSlotStateHex(dep_hex));
    lez.accounts[dep_hex] =
        makeAccountJson(REG_HEX, makeEntryStateHex(PROG_HEX, PROG_HEX, false, "swap", "", "", {"chain"}, 0));

    auto env = [](const char* k) {
        return std::string(k) == "LEZ_REGISTRY_PROGRAM_ID" ? REG_HEX : std::string();
    };
    RegistryService svc(lez, storage, tracker, {}, env, fastOpts());

    const auto all = svc.list();
    LOGOS_ASSERT_EQ(all["status"].get<std::string>(), std::string("ok"));
    LOGOS_ASSERT_EQ(all["count"].get<int>(), 1);

    // Exact tag match: "ai" must NOT match "chain"
    const auto miss = svc.search("", "", "ai");
    LOGOS_ASSERT_EQ(miss["count"].get<int>(), 0);
    const auto hit = svc.search("", "", "CHAIN");
    LOGOS_ASSERT_EQ(hit["count"].get<int>(), 1);

    // Corrupt entry bytes must propagate as error instead of being silently skipped
    lez.accounts[dep_hex] = makeAccountJson(REG_HEX, "deadbeef");
    const auto corrupt = svc.list();
    LOGOS_ASSERT_EQ(corrupt["status"].get<std::string>(), std::string("error"));
}
