#pragma once

#include "xuma/xuma_device_manager.hpp"
#include "xuma/xuma_memory_manager.hpp"
#include "xuma/xuma_profiler.hpp"
#include "xuma/xuma_resource_manager.hpp"
#include "xuma/xuma_sync_manager.hpp"
#include "xuma/xuma_transfer_manager.hpp"
#include "xuma/xuma_types.hpp"

#include <chrono>
#include <cstdint>

namespace xuma {

/// Top-level XUMA orchestrator.
/// Owns the full pipeline in strict lifecycle order:
///   DeviceManager -> SynchronizationManager -> MemoryManager -> TransferManager -> ResourceManager
/// and releases every subsystem in exact reverse order on shutdown.
class XumaContext {
public:
    XumaContext() = default;
    ~XumaContext();

    XumaContext(const XumaContext&) = delete;
    XumaContext& operator=(const XumaContext&) = delete;

    Status initialize(const ContextConfig& config = {});
    void shutdown() noexcept;

    bool is_initialized() const noexcept { return device_manager_.is_initialized(); }

    /// Advance frame: collect deferred GPU garbage, sample live DXGI/Windows telemetry,
    /// refresh dynamic policy if budget changed, and reset per-frame PCIe bandwidth budget.
    Status begin_frame(MemoryTelemetrySnapshot& out_snapshot);

    /// End frame: execute automated LRU residency pass & trim emptied pools.
    /// Optional `override_soft_vram_bytes` lets engines/tests enforce a stricter VRAM ceiling.
    ResidencyPassReport end_frame(std::uint64_t override_soft_vram_bytes = 0);

    /// Notify XUMA of a host/GPU out-of-memory error to trigger a 500 ms speculative-upload cooldown.
    void note_allocation_oom() noexcept;

    /// Current Schmitt-trigger host commit admission state.
    const CommitAdmissionState& commit_admission() const noexcept { return commit_admission_; }

    /// Pure deterministic policy computation (directly unit-testable without GPU hardware).
    static HardwareProfile classify_hardware(const AdapterCapabilities& caps) noexcept;
    static MemoryPolicy derive_policy(const AdapterCapabilities& caps, const MemoryTelemetrySnapshot& snap) noexcept;
    static CommitAdmissionState evaluate_commit_admission(
        const CommitAdmissionState& prev,
        std::uint64_t avail_phys_bytes,
        std::uint64_t avail_commit_bytes,
        std::uint64_t now_ms) noexcept;

    DeviceManager& device_manager() noexcept { return device_manager_; }
    const DeviceManager& device_manager() const noexcept { return device_manager_; }

    SynchronizationManager& sync_manager() noexcept { return sync_manager_; }
    const SynchronizationManager& sync_manager() const noexcept { return sync_manager_; }

    MemoryManager& memory_manager() noexcept { return memory_manager_; }
    const MemoryManager& memory_manager() const noexcept { return memory_manager_; }

    TransferManager& transfer_manager() noexcept { return transfer_manager_; }
    const TransferManager& transfer_manager() const noexcept { return transfer_manager_; }

    ResourceManager& resource_manager() noexcept { return resource_manager_; }
    const ResourceManager& resource_manager() const noexcept { return resource_manager_; }

    XumaProfiler& profiler() noexcept { return profiler_; }
    const XumaProfiler& profiler() const noexcept { return profiler_; }

    const AdapterCapabilities& capabilities() const noexcept { return device_manager_.capabilities(); }
    const MemoryPolicy& active_policy() const noexcept { return policy_; }
    const MemoryTelemetrySnapshot& last_telemetry() const noexcept { return last_telemetry_; }
    std::uint64_t current_frame() const noexcept { return frame_counter_; }

private:
    DeviceManager device_manager_{};
    SynchronizationManager sync_manager_{};
    MemoryManager memory_manager_{};
    TransferManager transfer_manager_{};
    ResourceManager resource_manager_{};
    XumaProfiler profiler_{};

    MemoryPolicy policy_{};
    MemoryTelemetrySnapshot last_telemetry_{};
    CommitAdmissionState commit_admission_{};
    std::uint64_t frame_counter_ = 0;
    std::chrono::steady_clock::time_point session_start_{};
    std::chrono::steady_clock::time_point frame_start_{};
};

} // namespace xuma
