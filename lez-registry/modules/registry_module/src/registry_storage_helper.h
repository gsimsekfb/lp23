#pragma once

#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <map>
#include <mutex>
#include <string>
#include <vector>

namespace registry_module::detail {

struct DownloadResult {
    bool completed = false;
    bool success = false;
    bool timedOut = false;
    std::vector<std::string> base64Chunks;
    std::string error;
};

struct UploadChunkResult {
    bool completed = false;
    bool success = false;
    bool timedOut = false;
    std::int64_t bytes = 0;
    std::string error;
};

/// Thread-safe tracker for `storage_module` async download/upload sessions.
/// Pure C++ with no Logos SDK dependencies so it can be unit tested directly.
class StorageSessionTracker {
public:
    void beginDownload(const std::string& session_id);
    void onDownloadProgress(const std::string& payload_json);
    void onDownloadDone(const std::string& payload_json);
    DownloadResult waitDownload(const std::string& session_id, std::chrono::milliseconds timeout);
    void cancelDownload(const std::string& session_id);

    void beginUploadChunk(const std::string& session_id);
    void onUploadProgress(const std::string& payload_json);
    UploadChunkResult waitUploadChunk(const std::string& session_id,
                                      std::chrono::milliseconds timeout);
    void cancelUpload(const std::string& session_id);

private:
    struct PendingDownload {
        bool done = false;
        bool success = false;
        std::vector<std::string> chunks;
        std::string error;
    };

    struct PendingUpload {
        bool done = false;
        bool success = false;
        std::int64_t bytes = 0;
        std::string error;
    };

    std::mutex mutex_;
    std::condition_variable cv_;
    std::map<std::string, PendingDownload> downloads_;
    std::map<std::string, PendingUpload> uploads_;
};

}  // namespace registry_module::detail
