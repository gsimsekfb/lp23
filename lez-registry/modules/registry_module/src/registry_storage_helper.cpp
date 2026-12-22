#include "registry_storage_helper.h"

#include <utility>

#include <nlohmann/json.hpp>

namespace registry_module::detail {

namespace {

using json = nlohmann::json;

std::string jsonString(const json& obj, const char* key) {
    const auto it = obj.find(key);
    return it != obj.end() && it->is_string() ? it->get<std::string>() : std::string();
}

bool jsonBool(const json& obj, const char* key, bool fallback = false) {
    const auto it = obj.find(key);
    return it != obj.end() && it->is_boolean() ? it->get<bool>() : fallback;
}

std::int64_t jsonInt64(const json& obj, const char* key, std::int64_t fallback = 0) {
    const auto it = obj.find(key);
    if (it == obj.end() || !it->is_number_integer()) return fallback;
    return it->get<std::int64_t>();
}

}  // namespace

void StorageSessionTracker::beginDownload(const std::string& session_id) {
    if (session_id.empty()) return;
    std::lock_guard<std::mutex> lock(mutex_);
    downloads_[session_id] = PendingDownload{};
}

void StorageSessionTracker::onDownloadProgress(const std::string& payload_json) {
    const json payload = json::parse(payload_json, nullptr, false);
    if (!payload.is_object()) return;
    const std::string session_id = jsonString(payload, "sessionId");
    if (session_id.empty()) return;

    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = downloads_.find(session_id);
    if (it == downloads_.end() || it->second.done) return;

    if (!jsonBool(payload, "success", true)) {
        it->second.done = true;
        it->second.success = false;
        it->second.error = jsonString(payload, "error");
        cv_.notify_all();
        return;
    }

    const std::string chunk = jsonString(payload, "chunk");
    if (!chunk.empty()) {
        it->second.chunks.push_back(chunk);
    }
}

void StorageSessionTracker::onDownloadDone(const std::string& payload_json) {
    const json payload = json::parse(payload_json, nullptr, false);
    if (!payload.is_object()) return;
    const std::string session_id = jsonString(payload, "sessionId");
    if (session_id.empty()) return;

    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = downloads_.find(session_id);
    if (it == downloads_.end()) return;

    it->second.done = true;
    it->second.success = jsonBool(payload, "success", false);
    if (!it->second.success) {
        it->second.error = jsonString(payload, "error");
        if (it->second.error.empty()) {
            it->second.error = "storage_download_failed";
        }
    }
    cv_.notify_all();
}

DownloadResult StorageSessionTracker::waitDownload(const std::string& session_id,
                                                   std::chrono::milliseconds timeout) {
    std::unique_lock<std::mutex> lock(mutex_);
    const auto ready = cv_.wait_for(lock, timeout, [&]() {
        const auto it = downloads_.find(session_id);
        return it == downloads_.end() || it->second.done;
    });

    DownloadResult result;
    const auto it = downloads_.find(session_id);
    if (!ready) {
        if (it != downloads_.end()) downloads_.erase(it);
        result.timedOut = true;
        result.error = "storage_download_timeout";
        return result;
    }
    if (it == downloads_.end()) {
        result.error = "storage_session_missing";
        return result;
    }

    result.completed = true;
    result.success = it->second.success;
    result.base64Chunks = std::move(it->second.chunks);
    result.error = std::move(it->second.error);
    downloads_.erase(it);
    return result;
}

void StorageSessionTracker::cancelDownload(const std::string& session_id) {
    std::lock_guard<std::mutex> lock(mutex_);
    downloads_.erase(session_id);
    cv_.notify_all();
}

void StorageSessionTracker::beginUploadChunk(const std::string& session_id) {
    if (session_id.empty()) return;
    std::lock_guard<std::mutex> lock(mutex_);
    uploads_[session_id] = PendingUpload{};
}

void StorageSessionTracker::onUploadProgress(const std::string& payload_json) {
    const json payload = json::parse(payload_json, nullptr, false);
    if (!payload.is_object()) return;
    const std::string session_id = jsonString(payload, "sessionId");
    if (session_id.empty()) return;

    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = uploads_.find(session_id);
    if (it == uploads_.end()) return;

    it->second.done = true;
    it->second.success = jsonBool(payload, "success", false);
    it->second.bytes = jsonInt64(payload, "bytes", 0);
    if (!it->second.success) {
        it->second.error = jsonString(payload, "error");
        if (it->second.error.empty()) {
            it->second.error = "storage_upload_failed";
        }
    }
    cv_.notify_all();
}

UploadChunkResult StorageSessionTracker::waitUploadChunk(const std::string& session_id,
                                                         std::chrono::milliseconds timeout) {
    std::unique_lock<std::mutex> lock(mutex_);
    const auto ready = cv_.wait_for(lock, timeout, [&]() {
        const auto it = uploads_.find(session_id);
        return it == uploads_.end() || it->second.done;
    });

    UploadChunkResult result;
    const auto it = uploads_.find(session_id);
    if (!ready) {
        if (it != uploads_.end()) uploads_.erase(it);
        result.timedOut = true;
        result.error = "storage_upload_timeout";
        return result;
    }
    if (it == uploads_.end()) {
        result.error = "storage_session_missing";
        return result;
    }

    result.completed = true;
    result.success = it->second.success;
    result.bytes = it->second.bytes;
    result.error = std::move(it->second.error);
    uploads_.erase(it);
    return result;
}

void StorageSessionTracker::cancelUpload(const std::string& session_id) {
    std::lock_guard<std::mutex> lock(mutex_);
    uploads_.erase(session_id);
    cv_.notify_all();
}

}  // namespace registry_module::detail
