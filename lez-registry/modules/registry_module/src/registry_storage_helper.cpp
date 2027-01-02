// Implements thread-safe session tracking, chunk buffering, and fan-out waiting for `storage_module` events.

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

DownloadHandle StorageSessionTracker::beginDownload(const std::string& session_id) {
    if (session_id.empty()) return {};
    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = downloads_.find(session_id);
    if (it != downloads_.end() && it->second && !it->second->done) {
        return {session_id, it->second, false};
    }
    auto state = std::make_shared<DownloadState>();
    downloads_[session_id] = state;
    return {session_id, std::move(state), true};
}

DownloadHandle StorageSessionTracker::rebindDownload(const DownloadHandle& handle,
                                                     const std::string& new_session_id) {
    if (!handle.state || !handle.isLeader || new_session_id.empty() ||
        new_session_id == handle.sessionId) {
        return handle;
    }
    std::lock_guard<std::mutex> lock(mutex_);
    const auto old_it = downloads_.find(handle.sessionId);
    if (old_it != downloads_.end() && old_it->second == handle.state) {
        downloads_.erase(old_it);
    }
    downloads_[new_session_id] = handle.state;
    return {new_session_id, handle.state, true};
}

void StorageSessionTracker::onDownloadProgress(const std::string& payload_json) {
    const json payload = json::parse(payload_json, nullptr, false);
    if (!payload.is_object()) return;
    const std::string session_id = jsonString(payload, "sessionId");
    if (session_id.empty()) return;

    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = downloads_.find(session_id);
    if (it == downloads_.end() || !it->second || it->second->done) return;

    if (!jsonBool(payload, "success", true)) {
        it->second->done = true;
        it->second->success = false;
        it->second->error = jsonString(payload, "error");
        if (it->second->error.empty()) {
            it->second->error = "storage_download_failed";
        }
        cv_.notify_all();
        return;
    }

    const std::string chunk = jsonString(payload, "chunk");
    if (!chunk.empty()) {
        if (chunk.size() > maxDownloadBase64Bytes_ ||
            it->second->totalBase64Bytes > maxDownloadBase64Bytes_ - chunk.size()) {
            it->second->done = true;
            it->second->success = false;
            it->second->overflowed = true;
            it->second->error = "storage_download_too_large";
            it->second->chunks.clear();
            cv_.notify_all();
            return;
        }
        it->second->totalBase64Bytes += chunk.size();
        it->second->chunks.push_back(chunk);
    }
}

void StorageSessionTracker::onDownloadDone(const std::string& payload_json) {
    const json payload = json::parse(payload_json, nullptr, false);
    if (!payload.is_object()) return;
    const std::string session_id = jsonString(payload, "sessionId");
    if (session_id.empty()) return;

    std::lock_guard<std::mutex> lock(mutex_);
    const auto it = downloads_.find(session_id);
    if (it == downloads_.end() || !it->second || it->second->done) return;

    it->second->done = true;
    it->second->success = jsonBool(payload, "success", false);
    if (!it->second->success) {
        it->second->error = jsonString(payload, "error");
        if (it->second->error.empty()) {
            it->second->error = "storage_download_failed";
        }
    }
    cv_.notify_all();
}

DownloadResult StorageSessionTracker::waitDownload(const DownloadHandle& handle,
                                                   std::chrono::milliseconds timeout) {
    DownloadResult result;
    if (!handle.state) {
        result.error = "storage_session_missing";
        return result;
    }

    std::unique_lock<std::mutex> lock(mutex_);
    const auto ready = cv_.wait_for(lock, timeout, [&]() { return handle.state->done; });

    const auto it = downloads_.find(handle.sessionId);
    if (!ready) {
        result.timedOut = true;
        result.error = "storage_download_timeout";
        if (handle.isLeader) {
            handle.state->done = true;
            handle.state->success = false;
            handle.state->error = "storage_download_timeout";
            if (it != downloads_.end() && it->second == handle.state) {
                downloads_.erase(it);
            }
            cv_.notify_all();
        }
        return result;
    }

    result.completed = true;
    result.success = handle.state->success;
    result.overflowed = handle.state->overflowed;
    result.base64Chunks = handle.state->chunks;
    result.error = handle.state->error;
    if (it != downloads_.end() && it->second == handle.state) {
        downloads_.erase(it);
    }
    return result;
}

void StorageSessionTracker::cancelDownload(const DownloadHandle& handle) {
    if (!handle.state || !handle.isLeader) return;
    std::lock_guard<std::mutex> lock(mutex_);
    handle.state->done = true;
    handle.state->success = false;
    if (handle.state->error.empty()) {
        handle.state->error = "storage_download_cancelled";
    }
    const auto it = downloads_.find(handle.sessionId);
    if (it != downloads_.end() && it->second == handle.state) {
        downloads_.erase(it);
    }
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

void StorageSessionTracker::cancelAll() {
    std::lock_guard<std::mutex> lock(mutex_);
    for (auto& [_, state] : downloads_) {
        if (state && !state->done) {
            state->done = true;
            state->success = false;
            state->error = "module_unloading";
        }
    }
    downloads_.clear();
    for (auto& [_, upload] : uploads_) {
        upload.done = true;
        upload.success = false;
        upload.error = "module_unloading";
    }
    uploads_.clear();
    cv_.notify_all();
}

}  // namespace registry_module::detail
