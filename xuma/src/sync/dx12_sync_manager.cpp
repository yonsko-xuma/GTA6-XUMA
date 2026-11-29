#include "xuma/xuma_sync_manager.hpp"

#include <windows.h>
#include <d3d12.h>
#include <wrl/client.h>

#include <array>
#include <mutex>
#include <utility>
#include <vector>

namespace xuma {

namespace {

using Microsoft::WRL::ComPtr;

constexpr std::size_t q_index(QueueType q) noexcept {
    return static_cast<std::size_t>(q);
}

D3D12_COMMAND_LIST_TYPE to_d3d12_queue_type(QueueType q) noexcept {
    switch (q) {
        case QueueType::Direct: return D3D12_COMMAND_LIST_TYPE_DIRECT;
        case QueueType::Copy: return D3D12_COMMAND_LIST_TYPE_COPY;
        case QueueType::Compute: return D3D12_COMMAND_LIST_TYPE_COMPUTE;
    }
    return D3D12_COMMAND_LIST_TYPE_DIRECT;
}

} // namespace

struct SynchronizationManager::Impl {
    struct QueueLane {
        ComPtr<ID3D12CommandQueue> queue;
        ComPtr<ID3D12Fence> fence;
        HANDLE wait_event = nullptr;
        std::uint64_t next_value = 1;
    };

    struct RetiredItem {
        std::vector<FencePoint> barriers;
        std::function<void()> cleanup;
    };

    ID3D12Device* device = nullptr; // non-owning (owned by DeviceManager)
    std::array<QueueLane, 3> lanes{};
    mutable std::mutex mutex;
    std::vector<RetiredItem> retired;
    bool initialized = false;
};

SynchronizationManager::SynchronizationManager() : impl_(std::make_unique<Impl>()) {}

SynchronizationManager::~SynchronizationManager() {
    shutdown();
}

Status SynchronizationManager::initialize(
    ID3D12Device* device,
    ID3D12CommandQueue* external_direct_queue,
    ID3D12CommandQueue* external_copy_queue,
    ID3D12CommandQueue* external_compute_queue) {
    shutdown();
    if (!device) {
        return Status::InvalidArgument;
    }
    impl_->device = device;

    const std::array<ID3D12CommandQueue*, 3> external_queues = {
        external_direct_queue,
        external_copy_queue,
        external_compute_queue,
    };

    constexpr std::array<QueueType, 3> kQueues = {QueueType::Direct, QueueType::Copy, QueueType::Compute};
    for (QueueType qt : kQueues) {
        auto& lane = impl_->lanes[q_index(qt)];
        ID3D12CommandQueue* ext_q = external_queues[q_index(qt)];
        if (ext_q != nullptr) {
            lane.queue = ext_q; // ComPtr AddRefs host engine queue non-destructively
        } else {
            D3D12_COMMAND_QUEUE_DESC qd{};
            qd.Type = to_d3d12_queue_type(qt);
            qd.Priority = D3D12_COMMAND_QUEUE_PRIORITY_NORMAL;
            qd.Flags = D3D12_COMMAND_QUEUE_FLAG_NONE;
            qd.NodeMask = 0;

            if (FAILED(device->CreateCommandQueue(&qd, IID_PPV_ARGS(&lane.queue)))) {
                shutdown();
                return Status::DeviceCreationFailed;
            }
        }
        if (FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&lane.fence)))) {
            shutdown();
            return Status::DeviceCreationFailed;
        }
        lane.wait_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!lane.wait_event) {
            shutdown();
            return Status::InternalError;
        }
        lane.next_value = 1;
    }

    impl_->initialized = true;
    return Status::Ok;
}

void SynchronizationManager::shutdown() noexcept {
    if (!impl_) {
        return;
    }
    if (impl_->initialized) {
        (void)wait_idle(3000);
    }

    // Drain any remaining deferred cleanups outside locks
    std::vector<Impl::RetiredItem> leftover;
    {
        std::lock_guard lock(impl_->mutex);
        leftover.swap(impl_->retired);
    }
    for (auto& item : leftover) {
        if (item.cleanup) {
            item.cleanup();
        }
    }

    // Strict reverse-order release
    for (auto& lane : impl_->lanes) {
        if (lane.wait_event) {
            CloseHandle(lane.wait_event);
            lane.wait_event = nullptr;
        }
        lane.fence.Reset();
        lane.queue.Reset();
        lane.next_value = 1;
    }
    impl_->device = nullptr;
    impl_->initialized = false;
}

bool SynchronizationManager::is_initialized() const noexcept {
    return impl_ && impl_->initialized;
}

Status SynchronizationManager::signal(QueueType queue, FencePoint& out_point) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    std::lock_guard lock(impl_->mutex);
    auto& lane = impl_->lanes[q_index(queue)];
    const std::uint64_t val = lane.next_value++;
    if (FAILED(lane.queue->Signal(lane.fence.Get(), val))) {
        if (FAILED(impl_->device->GetDeviceRemovedReason())) {
            return Status::DeviceRemoved;
        }
        return Status::InternalError;
    }
    out_point = FencePoint{queue, val};
    return Status::Ok;
}

Status SynchronizationManager::gpu_wait(QueueType waiter, const FencePoint& point) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    if (point.value == 0) {
        return Status::Ok;
    }
    auto& target_lane = impl_->lanes[q_index(waiter)];
    auto& src_lane = impl_->lanes[q_index(point.queue)];
    if (FAILED(target_lane.queue->Wait(src_lane.fence.Get(), point.value))) {
        if (FAILED(impl_->device->GetDeviceRemovedReason())) {
            return Status::DeviceRemoved;
        }
        return Status::InternalError;
    }
    return Status::Ok;
}

bool SynchronizationManager::is_completed(const FencePoint& point) const noexcept {
    if (!is_initialized()) {
        return true;
    }
    if (point.value == 0) {
        return true;
    }
    const auto& lane = impl_->lanes[q_index(point.queue)];
    const std::uint64_t completed = lane.fence->GetCompletedValue();
    if (completed == UINT64_MAX) {
        return false; // Device removed; caller should inspect via cpu_wait
    }
    return completed >= point.value;
}

Status SynchronizationManager::cpu_wait(const FencePoint& point, std::uint32_t timeout_ms) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    if (point.value == 0) {
        return Status::Ok;
    }

    auto& lane = impl_->lanes[q_index(point.queue)];
    const std::uint64_t initial = lane.fence->GetCompletedValue();
    if (initial == UINT64_MAX) {
        return Status::DeviceRemoved;
    }
    if (initial >= point.value) {
        return Status::Ok;
    }

    if (FAILED(lane.fence->SetEventOnCompletion(point.value, lane.wait_event))) {
        if (FAILED(impl_->device->GetDeviceRemovedReason())) {
            return Status::DeviceRemoved;
        }
        return Status::InternalError;
    }

    const DWORD wr = WaitForSingleObject(lane.wait_event, timeout_ms);
    const std::uint64_t after = lane.fence->GetCompletedValue();
    if (after == UINT64_MAX) {
        return Status::DeviceRemoved;
    }
    if (after >= point.value) {
        return Status::Ok;
    }
    if (wr == WAIT_TIMEOUT) {
        if (FAILED(impl_->device->GetDeviceRemovedReason())) {
            return Status::DeviceRemoved;
        }
        return Status::InternalError;
    }
    return Status::InternalError;
}

Status SynchronizationManager::wait_idle(std::uint32_t timeout_ms) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    constexpr std::array<QueueType, 3> kQueues = {QueueType::Direct, QueueType::Copy, QueueType::Compute};
    std::array<FencePoint, 3> pts{};
    for (std::size_t i = 0; i < kQueues.size(); ++i) {
        const Status st = signal(kQueues[i], pts[i]);
        if (st != Status::Ok) {
            return st;
        }
    }
    for (const auto& pt : pts) {
        const Status st = cpu_wait(pt, timeout_ms);
        if (st != Status::Ok) {
            return st;
        }
    }
    collect_garbage();
    return Status::Ok;
}

void SynchronizationManager::defer_until(const FencePoint& point, std::function<void()> cleanup) {
    if (!cleanup) {
        return;
    }
    if (!is_initialized() || is_completed(point)) {
        cleanup();
        return;
    }
    std::lock_guard lock(impl_->mutex);
    impl_->retired.push_back(Impl::RetiredItem{{point}, std::move(cleanup)});
}

void SynchronizationManager::defer_until_all_queues(std::function<void()> cleanup) {
    if (!cleanup) {
        return;
    }
    if (!is_initialized()) {
        cleanup();
        return;
    }
    std::vector<FencePoint> barriers;
    barriers.reserve(3);
    constexpr std::array<QueueType, 3> kQueues = {QueueType::Direct, QueueType::Copy, QueueType::Compute};
    for (QueueType qt : kQueues) {
        FencePoint pt{};
        if (signal(qt, pt) == Status::Ok) {
            barriers.push_back(pt);
        }
    }
    if (barriers.empty()) {
        cleanup();
        return;
    }
    std::lock_guard lock(impl_->mutex);
    impl_->retired.push_back(Impl::RetiredItem{std::move(barriers), std::move(cleanup)});
}

std::uint32_t SynchronizationManager::collect_garbage() {
    if (!is_initialized()) {
        return 0;
    }
    std::vector<std::function<void()>> ready;
    {
        std::lock_guard lock(impl_->mutex);
        std::vector<Impl::RetiredItem> kept;
        kept.reserve(impl_->retired.size());
        for (auto& item : impl_->retired) {
            bool done = true;
            for (const auto& pt : item.barriers) {
                if (!is_completed(pt)) {
                    done = false;
                    break;
                }
            }
            if (done) {
                ready.push_back(std::move(item.cleanup));
            } else {
                kept.push_back(std::move(item));
            }
        }
        impl_->retired.swap(kept);
    }
    // Execute cleanups strictly outside the mutex lock
    for (auto& fn : ready) {
        if (fn) {
            fn();
        }
    }
    return static_cast<std::uint32_t>(ready.size());
}

std::uint32_t SynchronizationManager::pending_retirements() const noexcept {
    if (!impl_) return 0;
    std::lock_guard lock(impl_->mutex);
    return static_cast<std::uint32_t>(impl_->retired.size());
}

ID3D12CommandQueue* SynchronizationManager::native_queue(QueueType queue) const noexcept {
    return is_initialized() ? impl_->lanes[q_index(queue)].queue.Get() : nullptr;
}

ID3D12Fence* SynchronizationManager::native_fence(QueueType queue) const noexcept {
    return is_initialized() ? impl_->lanes[q_index(queue)].fence.Get() : nullptr;
}

} // namespace xuma
