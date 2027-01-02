// Declares `StorageSessionTracker` and result types for coordinating async `storage_module` uploads and downloads.

#pragma once

#include <chrono>
#include <condition_variable>
#include <cstddef>
#include <cstdint>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

namespace registry_module::detail {

// Cap buffered base64 IDL downloads (6 MiB accommodates a 4 MiB decoded IDL + base64 overhead).
inline constexpr std::size_t MAX_IDL_BASE64_BYTES = 6u * 1024u * 1024u;

struct DownloadResult {
    bool completed = false;
    bool success = false;
    bool timedOut = false;
    bool overflowed = false;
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

struct DownloadState {
    bool done = false;
    bool success = false;
    bool overflowed = false;
    std::size_t totalBase64Bytes = 0;
    std::vector<std::string> chunks;
    std::string error;
};

/// Handle returned by `beginDownload` / `rebindDownload`.
/// Only the leader starts or cancels the underlying `storage_module` session;
/// concurrent callers for the same `sessionId` attach as followers and share the result.
struct DownloadHandle {
    std::string sessionId;
    std::shared_ptr<DownloadState> state;
    bool isLeader = false;
};

/// Thread-safe tracker for `storage_module` async download/upload sessions.
/// Pure C++ with no Logos SDK dependencies so it can be unit tested directly.
class StorageSessionTracker {
public:
    explicit StorageSessionTracker(std::size_t max_download_base64_bytes = MAX_IDL_BASE64_BYTES)
        : maxDownloadBase64Bytes_(max_download_base64_bytes) {}

    DownloadHandle beginDownload(const std::string& session_id);
    DownloadHandle rebindDownload(const DownloadHandle& handle, const std::string& new_session_id);
    void onDownloadProgress(const std::string& payload_json);
    void onDownloadDone(const std::string& payload_json);
    DownloadResult waitDownload(const DownloadHandle& handle, std::chrono::milliseconds timeout);
    void cancelDownload(const DownloadHandle& handle);

    void beginUploadChunk(const std::string& session_id);
    void onUploadProgress(const std::string& payload_json);
    UploadChunkResult waitUploadChunk(const std::string& session_id,
                                      std::chrono::milliseconds timeout);
    void cancelUpload(const std::string& session_id);

    /// Wakes all blocked download/upload waiters with `module_unloading`.
    void cancelAll();

private:
    struct PendingUpload {
        bool done = false;
        bool success = false;
        std::int64_t bytes = 0;
        std::string error;
    };

    std::size_t maxDownloadBase64Bytes_;
    std::mutex mutex_;
    std::condition_variable cv_;
    std::map<std::string, std::shared_ptr<DownloadState>> downloads_;
    std::map<std::string, PendingUpload> uploads_;
};

}  // namespace registry_module::detail
