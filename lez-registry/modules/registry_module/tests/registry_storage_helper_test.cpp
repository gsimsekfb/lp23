#include "registry_storage_helper.h"

#include <chrono>
#include <thread>

#include <logos_test.h>
#include <nlohmann/json.hpp>

using registry_module::detail::StorageSessionTracker;

LOGOS_TEST(storage_tracker_collects_chunks_and_isolates_sessions) {
    StorageSessionTracker tracker;
    tracker.beginDownload("cid-a");
    tracker.beginDownload("cid-b");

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

    const auto a = tracker.waitDownload("cid-a", std::chrono::milliseconds(200));
    LOGOS_ASSERT_TRUE(a.completed);
    LOGOS_ASSERT_TRUE(a.success);
    LOGOS_ASSERT_EQ(a.base64Chunks.size(), std::size_t{2});
    LOGOS_ASSERT_EQ(a.base64Chunks[0], std::string("YQ=="));
    LOGOS_ASSERT_EQ(a.base64Chunks[1], std::string("Yg=="));

    const auto b = tracker.waitDownload("cid-b", std::chrono::milliseconds(200));
    LOGOS_ASSERT_TRUE(b.completed);
    LOGOS_ASSERT_FALSE(b.success);
    LOGOS_ASSERT_EQ(b.error, std::string("not found"));
}

LOGOS_TEST(storage_tracker_handles_timeout_and_upload_ack) {
    StorageSessionTracker tracker;
    tracker.beginDownload("slow");
    const auto timed_out = tracker.waitDownload("slow", std::chrono::milliseconds(20));
    LOGOS_ASSERT_FALSE(timed_out.completed);
    LOGOS_ASSERT_TRUE(timed_out.timedOut);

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
