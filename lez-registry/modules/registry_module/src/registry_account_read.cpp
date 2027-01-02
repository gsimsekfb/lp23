// Validates and normalizes `lez_core::get_account_public` JSON payloads for `registry_ffi` decoding.

#include "registry_account_read.h"

#include <algorithm>
#include <cctype>

namespace registry_module::detail {

namespace {

bool isHexDigit(char c) {
    return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
}

bool isHexString(const std::string& s) {
    return std::all_of(s.begin(), s.end(), isHexDigit);
}

bool isUnsignedDecimal(const std::string& s) {
    return !s.empty() && std::all_of(s.begin(), s.end(), [](unsigned char c) {
        return std::isdigit(c) != 0;
    });
}

std::string lowercase(std::string s) {
    std::transform(s.begin(), s.end(), s.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    return s;
}

}  // namespace

bool parseLezAccount(const std::string& raw, nlohmann::json& out) {
    if (raw.empty()) return false;
    const nlohmann::json parsed = nlohmann::json::parse(raw, nullptr, false);
    if (!parsed.is_object()) return false;

    const auto nonce = parsed.find("nonce");
    if (nonce == parsed.end() || !nonce->is_string()
        || !isUnsignedDecimal(nonce->get<std::string>())) {
        return false;
    }

    const auto states = parsed.find("actor_states");
    if (states == parsed.end() || !states->is_array()) return false;

    nlohmann::json normalized_states = nlohmann::json::array();
    for (const auto& entry : *states) {
        if (!entry.is_object()) return false;
        const auto program = entry.find("program");
        const auto data = entry.find("data");
        if (program == entry.end() || !program->is_string()
            || data == entry.end() || !data->is_string()) {
            return false;
        }
        const std::string prog_str = program->get<std::string>();
        const std::string data_str = data->get<std::string>();
        if (prog_str.size() != 64 || !isHexString(prog_str)) return false;
        if ((data_str.size() % 2) != 0 || !isHexString(data_str)) return false;
        normalized_states.push_back({
            {"program", lowercase(prog_str)},
            {"data", lowercase(data_str)},
        });
    }

    out = {
        {"nonce", nonce->get<std::string>()},
        {"actor_states", std::move(normalized_states)},
    };
    return true;
}

}  // namespace registry_module::detail
