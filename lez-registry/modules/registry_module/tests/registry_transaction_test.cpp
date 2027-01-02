// Unit tests for `registry_ffi` transaction plan parsing and fee-payer validation helpers.
#include "registry_transaction.h"

#include <string>

#include <logos_test.h>
#include <nlohmann/json.hpp>

using registry_module::detail::jsonMessageBytes;
using registry_module::detail::payerAllowed;
using registry_module::detail::parseTransactionPlan;
using registry_module::detail::TransactionPlan;

namespace {

const std::string REG = std::string(64, '9');
const std::string SIGNER = std::string(64, '1');
const std::string ENTRY_PDA = std::string(64, '2');
const std::string SLOT_PDA = std::string(64, '3');

nlohmann::json validPlan() {
    return {
        {"programId", REG},
        {"accountIds", {SIGNER, ENTRY_PDA, SLOT_PDA}},
        {"actorPrograms", {REG, REG, REG}},
        {"signingRequirements", {true, false, false}},
        {"rootMention", 0},
        {"message", {0, 1, 255}},
    };
}

}  // namespace

LOGOS_TEST(json_message_bytes_validates_byte_range) {
    const auto ok = jsonMessageBytes(nlohmann::json::array({0, 42, 255}));
    LOGOS_ASSERT_EQ(ok.size(), std::size_t{3});
    LOGOS_ASSERT_EQ(ok[2], std::uint8_t{255});
    LOGOS_ASSERT_TRUE(jsonMessageBytes(nlohmann::json::array({-1})).empty());
    LOGOS_ASSERT_TRUE(jsonMessageBytes(nlohmann::json::array({256})).empty());
    LOGOS_ASSERT_TRUE(jsonMessageBytes(nlohmann::json::object()).empty());
}

LOGOS_TEST(parse_transaction_plan_accepts_valid_and_rejects_bad) {
    TransactionPlan out;
    LOGOS_ASSERT_TRUE(parseTransactionPlan(validPlan(), REG, out));
    LOGOS_ASSERT_EQ(out.accountIds.size(), std::size_t{3});
    LOGOS_ASSERT_EQ(out.rootMention, std::uint64_t{0});

    auto bad_prog = validPlan();
    bad_prog["programId"] = std::string(64, '8');
    LOGOS_ASSERT_FALSE(parseTransactionPlan(bad_prog, REG, out));

    auto dup_acct = validPlan();
    dup_acct["accountIds"] = {SIGNER, SIGNER, SLOT_PDA};
    LOGOS_ASSERT_FALSE(parseTransactionPlan(dup_acct, REG, out));

    auto empty_msg = validPlan();
    empty_msg["message"] = nlohmann::json::array();
    LOGOS_ASSERT_FALSE(parseTransactionPlan(empty_msg, REG, out));
}

LOGOS_TEST(payer_allowed_forbids_non_signing_mention) {
    TransactionPlan plan;
    LOGOS_ASSERT_TRUE(parseTransactionPlan(validPlan(), REG, plan));
    LOGOS_ASSERT_TRUE(payerAllowed(plan, SIGNER));
    LOGOS_ASSERT_TRUE(payerAllowed(plan, std::string(64, 'a')));
    LOGOS_ASSERT_FALSE(payerAllowed(plan, ENTRY_PDA));
    LOGOS_ASSERT_FALSE(payerAllowed(plan, SLOT_PDA));
    LOGOS_ASSERT_FALSE(payerAllowed(plan, std::string(64, '0')));
}
