// Declares JSON normalization helpers for public account responses returned by `lez_core`.

#pragma once

#include <string>

#include <nlohmann/json.hpp>

namespace registry_module::detail {

/// Validates and normalizes the JSON returned by `lez_core::get_account_public`
/// into `{ "nonce": "<digits>", "actor_states": [{ "program": "<64 lower hex>", "data": "<even lower hex>" }] }`.
bool parseLezAccount(const std::string& raw, nlohmann::json& out);

}  // namespace registry_module::detail
