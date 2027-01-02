// Declares transaction plan parsing and fee-payer validation helpers for `lez_core` submissions.

#pragma once

#include <cstdint>
#include <string>
#include <vector>

#include <nlohmann/json.hpp>

namespace registry_module::detail {

struct TransactionPlan {
    std::vector<std::string> accountIds;
    std::vector<std::string> actorPrograms;
    std::vector<bool> signingRequirements;
    std::uint64_t rootMention = 0;
    std::vector<std::uint8_t> message;
};

/// Parses a JSON array of byte values (0..=255). Returns empty on invalid input.
std::vector<std::uint8_t> jsonMessageBytes(const nlohmann::json& input);

/// Validates and parses a TransactionPlan JSON produced by `registry_ffi`.
bool parseTransactionPlan(const nlohmann::json& plan,
                          const std::string& program_id_hex,
                          TransactionPlan& out);

/// Returns false if `payer_hex` is malformed or appears in `plan` as a non-signing mention.
bool payerAllowed(const TransactionPlan& plan, const std::string& payer_hex);

}  // namespace registry_module::detail
