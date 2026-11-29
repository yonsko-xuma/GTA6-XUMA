#pragma once

#include "xuma/xuma_types.hpp"

#include <cstdint>
#include <functional>
#include <memory>

struct ID3D12CommandQueue;
struct ID3D12Device;
struct ID3D12Fence;

namespace xuma {

enum class QueueType : std::uint8_t {
    Direct = 0,
    Copy = 1,
    Compute = 2,
};

struct FencePoint {
    QueueType queue = QueueType::Direct;
    std::uint64_t value = 0;
};

/// Multi-queue CPU/GPU synchronization, TDR detection, and fence-guarded deferred retirement.
class SynchronizationManager {
public:
    SynchronizationManager();
    ~SynchronizationManager();

    SynchronizationManager(const SynchronizationManager&) = delete;
    SynchronizationManager& operator=(const SynchronizationManager&) = delete;

    /// Create Direct, Copy, and Compute command queues with paired timeline fences.
    /// Optional external queues from a host engine are AddRef'd and shared non-destructively.
    Status initialize(
        ID3D12Device* device,
        ID3D12CommandQueue* external_direct_queue = nullptr,
        ID3D12CommandQueue* external_copy_queue = nullptr,
        ID3D12CommandQueue* external_compute_queue = nullptr);

    /// Flush all queues, reap all retired callbacks, and release COM/Win32 objects in reverse order.
    void shutdown() noexcept;

    bool is_initialized() const noexcept;

    /// Signal the given queue's timeline fence and return the monotonically increasing fence point.
    Status signal(QueueType queue, FencePoint& out_point);

    /// Insert a GPU-side wait on `waiter` for `point` without stalling the CPU.
    Status gpu_wait(QueueType waiter, const FencePoint& point);

    /// Non-blocking check whether `point` has completed on the GPU.
    bool is_completed(const FencePoint& point) const noexcept;

    /// CPU wait until `point` completes (detects UINT64_MAX / DXGI_ERROR_DEVICE_REMOVED).
    Status cpu_wait(const FencePoint& point, std::uint32_t timeout_ms = 5000);

    /// Wait for all work submitted to all queues to finish.
    Status wait_idle(std::uint32_t timeout_ms = 5000);

    /// Schedule a cleanup callback (COM release, TLSF free, etc.) to execute strictly after `point` completes.
    void defer_until(const FencePoint& point, std::function<void()> cleanup);

    /// Schedule cleanup to execute after ALL active queues finish their current timeline work.
    void defer_until_all_queues(std::function<void()> cleanup);

    /// Reap all completed deferred cleanups (executes callbacks outside internal mutex locks).
    std::uint32_t collect_garbage();

    std::uint32_t pending_retirements() const noexcept;

    ID3D12CommandQueue* native_queue(QueueType queue) const noexcept;
    ID3D12Fence* native_fence(QueueType queue) const noexcept;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace xuma
