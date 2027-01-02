// Unit tests for `StorageSessionTracker` concurrent chunk collection, fan-out, bounds, and cancellation.
#include "registry_storage_helper.h"

#include <chrono>
#include <thread>

#include <logos_test.h>
#include <nlohmann/json.hpp>

using registry_module::detail::DownloadHandle;
using registry_module::detail::DownloadResult;
using registry_module::detail::StorageSessionTracker;

LOGOS_TEST(storage_tracker_collects_chunks_and_isolates_sessions) {
    StorageSessionTracker tracker;
    const DownloadHandle ha = tracker.beginDownload("cid-a");
    const DownloadHandle hb = tracker.beginDownload("cid-b");
    LOGOS_ASSERT_TRUE(ha.isLeader);
    LOGOS_ASSERT_TRUE(hb.isLeader);

    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "cid-a"}, {"chunk", "YQ=="}}.dump());
    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "cid-b"}, {"chunk", "eg=="}}.dump());
    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "cid-a"}, {"chunk", "Yg=="}}.dump());
    tracker.onDownloadDone(nlohmann::json{
        {"success", true}, {"sessionId", "cid-a"}}.dump());
    tracker.onDownloadDone(nlohmann::json{
        {"success", false}, {"sessionId", "cid-b"}, {"error", "not found"}}.dump());

    const auto a = tracker.waitDownload(ha, std::chrono::milliseconds(200));
    LOGOS_ASSERT_TRUE(a.completed);
    LOGOS_ASSERT_TRUE(a.success);
    LOGOS_ASSERT_EQ(a.base64Chunks.size(), std::size_t{2});
    LOGOS_ASSERT_EQ(a.base64Chunks[0], std::string("YQ=="));
    LOGOS_ASSERT_EQ(a.base64Chunks[1], std::string("Yg=="));

    const auto b = tracker.waitDownload(hb, std::chrono::milliseconds(200));
    LOGOS_ASSERT_TRUE(b.completed);
    LOGOS_ASSERT_FALSE(b.success);
    LOGOS_ASSERT_EQ(b.error, std::string("not found"));
}

LOGOS_TEST(storage_tracker_concurrent_same_cid_fans_out_cleanly) {
    StorageSessionTracker tracker;
    const DownloadHandle leader = tracker.beginDownload("shared-cid");
    const DownloadHandle follower = tracker.beginDownload("shared-cid");
    LOGOS_ASSERT_TRUE(leader.isLeader);
    LOGOS_ASSERT_FALSE(follower.isLeader);

    DownloadResult r1;
    DownloadResult r2;
    std::thread t1([&]() { r1 = tracker.waitDownload(leader, std::chrono::milliseconds(500)); });
    std::thread t2([&]() { r2 = tracker.waitDownload(follower, std::chrono::milliseconds(500)); });

    std::this_thread::sleep_for(std::chrono::milliseconds(15));
    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "shared-cid"}, {"chunk", "YQ=="}}.dump());
    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "shared-cid"}, {"chunk", "Yg=="}}.dump());
    tracker.onDownloadDone(nlohmann::json{
        {"success", true}, {"sessionId", "shared-cid"}}.dump());

    t1.join();
    t2.join();

    LOGOS_ASSERT_TRUE(r1.completed && r1.success);
    LOGOS_ASSERT_TRUE(r2.completed && r2.success);
    LOGOS_ASSERT_EQ(r1.base64Chunks.size(), std::size_t{2});
    LOGOS_ASSERT_EQ(r2.base64Chunks.size(), std::size_t{2});
}

LOGOS_TEST(storage_tracker_enforces_size_limit_overflow) {
    StorageSessionTracker tracker(8);
    const DownloadHandle h = tracker.beginDownload("big");
    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "big"}, {"chunk", "AAAA"}}.dump());
    tracker.onDownloadProgress(nlohmann::json{
        {"success", true}, {"sessionId", "big"}, {"chunk", "BBBBBB"}}.dump());

    const auto res = tracker.waitDownload(h, std::chrono::milliseconds(200));
    LOGOS_ASSERT_TRUE(res.completed);
    LOGOS_ASSERT_FALSE(res.success);
    LOGOS_ASSERT_TRUE(res.overflowed);
    LOGOS_ASSERT_EQ(res.error, std::string("storage_download_too_large"));
    LOGOS_ASSERT_TRUE(res.base64Chunks.empty());
}

LOGOS_TEST(storage_tracker_handles_timeout_cancel_all_and_upload_ack) {
    StorageSessionTracker tracker;
    const DownloadHandle slow = tracker.beginDownload("slow");
    const auto timed_out = tracker.waitDownload(slow, std::chrono::milliseconds(20));
    LOGOS_ASSERT_FALSE(timed_out.completed);
    LOGOS_ASSERT_TRUE(timed_out.timedOut);

    const DownloadHandle dl_cancel = tracker.beginDownload("cancel-me");
    tracker.beginUploadChunk("ul-cancel");
    DownloadResult dl_res;
    std::thread w1([&]() { dl_res = tracker.waitDownload(dl_cancel, std::chrono::milliseconds(500)); });
    registry_module::detail::UploadChunkResult ul_res;
    std::thread w2([&]() { ul_res = tracker.waitUploadChunk("ul-cancel", std::chrono::milliseconds(500)); });

    std::this_thread::sleep_for(std::chrono::milliseconds(15));
    tracker.cancelAll();
    w1.join();
    w2.join();
    LOGOS_ASSERT_TRUE(dl_res.completed && !dl_res.success);
    LOGOS_ASSERT_EQ(dl_res.error, std::string("module_unloading"));
    LOGOS_ASSERT_FALSE(ul_res.completed);
    LOGOS_ASSERT_EQ(ul_res.error, std::string("storage_session_missing"));

    tracker.beginUploadChunk("sess-1");
    std::thread sender([&]() {
        std::this_thread::sleep_for(std::chrono::milliseconds(10));
        tracker.onUploadProgress(nlohmann::json{
            {"success", true}, {"sessionId", "sess-1"}, {"bytes", 128}}.dump());
    });
    const auto up = tracker.waitUploadChunk("sess-1", std::chrono::milliseconds(500));
    sender.join();
    LOGOS_ASSERT_TRUE(up.completed);
    LOGOS_ASSERT_TRUE(up.success);
    LOGOS_ASSERT_EQ(up.bytes, std::int64_t{128});
}
