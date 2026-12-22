#include "registry_account_read.h"

#include <string>

#include <logos_test.h>
#include <nlohmann/json.hpp>

using registry_module::detail::actorStateHex;
using registry_module::detail::parseLezAccount;

namespace {

const std::string REG = std::string(64, 'a');
const std::string LOADER = std::string(64, 'b');

bool parses(const nlohmann::json& raw) {
    nlohmann::json account;
    return parseLezAccount(raw.dump(), account);
}

}  // namespace

LOGOS_TEST(account_read_normalizes_nonce_and_actor_states) {
    const nlohmann::json raw = {
        {"nonce", "42"},
        {"actor_states",
         {{{"program", std::string(64, 'A')}, {"data", "0A0b"}},
          {{"program", LOADER}, {"data", ""}}}},
    };
    nlohmann::json account;
    LOGOS_ASSERT_TRUE(parseLezAccount(raw.dump(), account));
    LOGOS_ASSERT_EQ(account["nonce"].get<std::string>(), std::string("42"));
    LOGOS_ASSERT_EQ(account["actor_states"].size(), std::size_t{2});
    LOGOS_ASSERT_EQ(account["actor_states"][0]["program"].get<std::string>(), REG);
    LOGOS_ASSERT_EQ(account["actor_states"][0]["data"].get<std::string>(), std::string("0a0b"));
}

LOGOS_TEST(account_read_rejects_malformed_shapes) {
    LOGOS_ASSERT_FALSE(parses({{"nonce", "0"}}));
    LOGOS_ASSERT_FALSE(parses({{"nonce", 0}, {"actor_states", nlohmann::json::array()}}));
    LOGOS_ASSERT_FALSE(parses({{"nonce", "-1"}, {"actor_states", nlohmann::json::array()}}));
    LOGOS_ASSERT_FALSE(parses({{"nonce", "0"},
                               {"actor_states", {{{"program", REG.substr(2)}, {"data", ""}}}}}));
    LOGOS_ASSERT_FALSE(parses({{"nonce", "0"},
                               {"actor_states", {{{"program", REG}, {"data", "abc"}}}}}));
    LOGOS_ASSERT_FALSE(parses({{"nonce", "0"},
                               {"actor_states", {{{"program", REG}, {"data", "zz"}}}}}));
    nlohmann::json account;
    LOGOS_ASSERT_FALSE(parseLezAccount("not json", account));
    LOGOS_ASSERT_FALSE(parseLezAccount("", account));
}

LOGOS_TEST(actor_state_picks_requested_program) {
    nlohmann::json account;
    LOGOS_ASSERT_TRUE(parseLezAccount(
        nlohmann::json{
            {"nonce", "1"},
            {"actor_states",
             {{{"program", REG}, {"data", "01"}},
              {{"program", LOADER}, {"data", "00ff"}}}},
        }.dump(),
        account));
    LOGOS_ASSERT_EQ(actorStateHex(account, LOADER), std::string("00ff"));
    LOGOS_ASSERT_EQ(actorStateHex(account, std::string(64, 'A')), std::string("01"));
    LOGOS_ASSERT_EQ(actorStateHex(account, std::string(64, 'c')), std::string());
}
