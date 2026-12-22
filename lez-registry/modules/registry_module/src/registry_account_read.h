#pragma once

#include <string>

#include <nlohmann/json.hpp>

namespace registry_module::detail {

/// Validates and normalizes the JSON returned by `lez_core::get_account_public`
/// into `{ "nonce": "<digits>", "actor_states": [{ "program": "<64 lower hex>", "data": "<even lower hex>" }] }`.
bool parseLezAccount(const std::string& raw, nlohmann::json& out);

/// Returns the lowercased hex actor state bytes for `program_id_hex`, or empty if absent.
std::string actorStateHex(const nlohmann::json& account, const std::string& program_id_hex);

}  // namespace registry_module::detail
