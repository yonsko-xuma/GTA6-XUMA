#include "xuma/xuma_core.hpp"

#include <algorithm>

namespace xuma {

namespace {
constexpr std::uint64_t kMiB = 1024ULL * 1024ULL;
constexpr std::uint64_t kGiB = 1024ULL * kMiB;
} // namespace

XumaContext::~XumaContext() {
    shutdown();
}

HardwareProfile XumaContext::classify_hardware(const AdapterCapabilities& caps) noexcept {
    if (caps.is_uma && caps.dedicated_vram_bytes < 2ULL * kGiB) {
        return HardwareProfile::IntegratedUma;
    }
    const std::uint64_t vram_mb = caps.dedicated_vram_bytes / kMiB;
    if (vram_mb <= 6400) {
        return HardwareProfile::DiscreteLowVram;
    }
    if (vram_mb <= 9216) {
        return HardwareProfile::Discrete8GB;
    }
    if (vram_mb <= 14336) {
        return HardwareProfile::Discrete12GB;
    }
    return HardwareProfile::Discrete16GBPlus;
}

MemoryPolicy XumaContext::derive_policy(const AdapterCapabilities& caps, const MemoryTelemetrySnapshot& snap) noexcept {
    MemoryPolicy pol{};
    pol.profile = classify_hardware(caps);

    const std::uint64_t effective_budget =
        snap.vram_local.budget_bytes > 0 ? snap.vram_local.budget_bytes : caps.dedicated_vram_bytes;

    switch (pol.profile) {
        case HardwareProfile::DiscreteLowVram:
            pol.vram_soft_limit_bytes = (effective_budget * 72) / 100;
            pol.vram_hard_limit_bytes = (effective_budget * 85) / 100;
            pol.vram_buffer_tier_cap_bytes = std::clamp((effective_budget * 18) / 100, 384ULL * kMiB, 1024ULL * kMiB);
            pol.staging_ring_bytes = 32ULL * kMiB;
            pol.pcie_budget_per_frame_bytes = 12ULL * kMiB;
            pol.eviction_grace_frames = 60;
            pol.eviction_grace_ms = 1000;
            break;
        case HardwareProfile::Discrete8GB:
            pol.vram_soft_limit_bytes = (effective_budget * 76) / 100;
            pol.vram_hard_limit_bytes = (effective_budget * 88) / 100;
            pol.vram_buffer_tier_cap_bytes = std::clamp((effective_budget * 22) / 100, 512ULL * kMiB, 2048ULL * kMiB);
            pol.staging_ring_bytes = 32ULL * kMiB;
            pol.pcie_budget_per_frame_bytes = 16ULL * kMiB;
            pol.eviction_grace_frames = 90;
            pol.eviction_grace_ms = 1500;
            break;
        case HardwareProfile::Discrete12GB:
            pol.vram_soft_limit_bytes = (effective_budget * 80) / 100;
            pol.vram_hard_limit_bytes = (effective_budget * 90) / 100;
            pol.vram_buffer_tier_cap_bytes = std::clamp((effective_budget * 22) / 100, 1024ULL * kMiB, 2560ULL * kMiB);
            pol.staging_ring_bytes = 64ULL * kMiB;
            pol.pcie_budget_per_frame_bytes = 24ULL * kMiB;
            pol.eviction_grace_frames = 120;
            pol.eviction_grace_ms = 2500;
            break;
        case HardwareProfile::Discrete16GBPlus:
            pol.vram_soft_limit_bytes = (effective_budget * 82) / 100;
            pol.vram_hard_limit_bytes = (effective_budget * 92) / 100;
            pol.vram_buffer_tier_cap_bytes = std::clamp((effective_budget * 25) / 100, 2048ULL * kMiB, 4096ULL * kMiB);
            pol.staging_ring_bytes = 64ULL * kMiB;
            pol.pcie_budget_per_frame_bytes = 32ULL * kMiB;
            pol.eviction_grace_frames = 180;
            pol.eviction_grace_ms = 4000;
            break;
        case HardwareProfile::IntegratedUma:
            pol.vram_soft_limit_bytes = (effective_budget * 75) / 100;
            pol.vram_hard_limit_bytes = (effective_budget * 88) / 100;
            pol.vram_buffer_tier_cap_bytes = std::clamp((effective_budget * 20) / 100, 512ULL * kMiB, 2048ULL * kMiB);
            pol.staging_ring_bytes = 32ULL * kMiB;
            pol.pcie_budget_per_frame_bytes = 32ULL * kMiB;
            pol.eviction_grace_frames = 120;
            pol.eviction_grace_ms = 2000;
            break;
    }

    pol.vram_buffer_min_bytes = 65536ULL; // Keep >=64 KiB hot buffers in fast VRAM to avoid PCIe latency
    const std::uint64_t safe_commit_share = (snap.system.available_commit_bytes * 40) / 100;
    const std::uint64_t phys_cap = (snap.system.total_physical_bytes * 35) / 100;
    pol.ram_backing_limit_bytes = std::min(safe_commit_share, phys_cap > 0 ? phys_cap : 8ULL * kGiB);

    pol.prefer_gpu_upload_rebar = caps.gpu_upload_heap_supported && !caps.is_uma;
    pol.enable_tiled_64k_streaming = (caps.tiled_resources_tier >= 2);
    return pol;
}

CommitAdmissionState XumaContext::evaluate_commit_admission(
    const CommitAdmissionState& prev,
    std::uint64_t avail_phys_bytes,
    std::uint64_t avail_commit_bytes,
    std::uint64_t now_ms) noexcept {
    CommitAdmissionState next = prev;
    // Schmitt-trigger hysteresis: enter <=3 GiB phys or <=4 GiB commit; exit only >=5 GiB phys AND >=6 GiB commit
    if (prev.host_pressured) {
        next.host_pressured = (avail_phys_bytes < 5ULL * kGiB) || (avail_commit_bytes < 6ULL * kGiB);
    } else {
        next.host_pressured = (avail_phys_bytes <= 3ULL * kGiB) || (avail_commit_bytes <= 4ULL * kGiB);
    }
    const bool in_backoff = (now_ms < prev.backoff_until_ms);
    next.critical_commit = in_backoff || (avail_commit_bytes < 1536ULL * kMiB);
    next.allow_speculative_upload = !in_backoff && (avail_commit_bytes >= 512ULL * kMiB);
    next.allow_staging_growth = !in_backoff && (avail_commit_bytes >= 1024ULL * kMiB);
    return next;
}

void XumaContext::note_allocation_oom() noexcept {
    const auto now_ms = static_cast<std::uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now() - session_start_).count());
    commit_admission_.backoff_until_ms = std::max(commit_admission_.backoff_until_ms, now_ms + 500ULL);
    commit_admission_.critical_commit = true;
    commit_admission_.allow_speculative_upload = false;
    commit_admission_.allow_staging_growth = false;
}

Status XumaContext::initialize(const ContextConfig& config) {
    shutdown();

    // 1. Device Manager
    Status st = device_manager_.initialize(config);
    if (st != Status::Ok) return st;

    frame_counter_ = 0;
    st = device_manager_.sample_telemetry(frame_counter_, last_telemetry_);
    if (st != Status::Ok) {
        shutdown();
        return st;
    }
    policy_ = derive_policy(device_manager_.capabilities(), last_telemetry_);

    ID3D12Device* dev = device_manager_.native_d3d12_device();

    // 2. Synchronization Manager (adopts optional host engine queues non-destructively)
    st = sync_manager_.initialize(
        dev,
        static_cast<ID3D12CommandQueue*>(config.external_direct_queue),
        static_cast<ID3D12CommandQueue*>(config.external_copy_queue),
        static_cast<ID3D12CommandQueue*>(config.external_compute_queue));
    if (st != Status::Ok) {
        shutdown();
        return st;
    }

    // 3. Memory Manager
    st = memory_manager_.initialize(dev, device_manager_.capabilities(), &sync_manager_);
    if (st != Status::Ok) {
        shutdown();
        return st;
    }

    // 4. Transfer Manager (staging size scaled safely to commit headroom)
    const std::uint64_t staging_sz = std::min<std::uint64_t>(policy_.staging_ring_bytes, 32ULL * kMiB);
    st = transfer_manager_.initialize(dev, &sync_manager_, staging_sz, 16ULL * kMiB);
    if (st != Status::Ok) {
        shutdown();
        return st;
    }

    // 5. Resource Manager + Scheduler + Residency Controller
    st = resource_manager_.initialize(dev, device_manager_.capabilities(), &sync_manager_, &memory_manager_, &transfer_manager_);
    if (st != Status::Ok) {
        shutdown();
        return st;
    }
    resource_manager_.set_vram_buffer_tier_cap(policy_.vram_buffer_tier_cap_bytes);

    profiler_.clear();
    profiler_.set_enabled(config.enable_profiler);
    session_start_ = std::chrono::steady_clock::now();
    frame_start_ = session_start_;
    commit_admission_ = evaluate_commit_admission(
        {},
        last_telemetry_.system.available_physical_bytes,
        last_telemetry_.system.available_commit_bytes,
        0);

    return Status::Ok;
}

void XumaContext::shutdown() noexcept {
    // Strict reverse-order teardown
    resource_manager_.shutdown();
    transfer_manager_.shutdown();
    memory_manager_.shutdown();
    sync_manager_.shutdown();
    device_manager_.shutdown();
    policy_ = {};
    last_telemetry_ = {};
    commit_admission_ = {};
    frame_counter_ = 0;
}

Status XumaContext::begin_frame(MemoryTelemetrySnapshot& out_snapshot) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    ++frame_counter_;
    frame_start_ = std::chrono::steady_clock::now();

    sync_manager_.collect_garbage();

    const Status st = device_manager_.sample_telemetry(frame_counter_, last_telemetry_);
    if (st != Status::Ok) {
        return st;
    }

    if (last_telemetry_.budget_change_signaled || (frame_counter_ % 60 == 0)) {
        policy_ = derive_policy(device_manager_.capabilities(), last_telemetry_);
        resource_manager_.set_vram_buffer_tier_cap(policy_.vram_buffer_tier_cap_bytes);
    }

    const auto now_ms = static_cast<std::uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(frame_start_ - session_start_).count());
    commit_admission_ = evaluate_commit_admission(
        commit_admission_,
        last_telemetry_.system.available_physical_bytes,
        last_telemetry_.system.available_commit_bytes,
        now_ms);

    const std::uint64_t effective_pcie_budget = commit_admission_.critical_commit
        ? std::min<std::uint64_t>(policy_.pcie_budget_per_frame_bytes, 16ULL * kMiB)
        : policy_.pcie_budget_per_frame_bytes;
    transfer_manager_.begin_frame(effective_pcie_budget);
    out_snapshot = last_telemetry_;
    return Status::Ok;
}

ResidencyPassReport XumaContext::end_frame(std::uint64_t override_soft_vram_bytes) {
    if (!is_initialized()) {
        return {};
    }
    const std::uint64_t soft_limit =
        (override_soft_vram_bytes > 0) ? override_soft_vram_bytes : policy_.vram_soft_limit_bytes;
    const std::uint32_t effective_grace_ms =
        (override_soft_vram_bytes > 0 || last_telemetry_.vram_pressure == MemoryPressure::Critical)
            ? 0u
            : (last_telemetry_.vram_pressure == MemoryPressure::High ? 1000u : policy_.eviction_grace_ms);
    const ResidencyPassReport rep = resource_manager_.run_residency_pass(
        frame_counter_,
        soft_limit,
        policy_.ram_backing_limit_bytes,
        policy_.eviction_grace_frames,
        effective_grace_ms);

    if (profiler_.is_enabled()) {
        const auto now = std::chrono::steady_clock::now();
        const auto rstats = resource_manager_.stats();
        const auto tstats = transfer_manager_.stats();

        FrameProfileSample sample{};
        sample.frame_index = frame_counter_;
        sample.timestamp_us = static_cast<std::uint64_t>(
            std::chrono::duration_cast<std::chrono::microseconds>(now - session_start_).count());
        sample.frame_cpu_ms =
            static_cast<double>(std::chrono::duration_cast<std::chrono::microseconds>(now - frame_start_).count()) / 1000.0;
        sample.dxgi_vram_usage_bytes = last_telemetry_.vram_local.current_usage_bytes;
        sample.dxgi_vram_budget_bytes = last_telemetry_.vram_local.budget_bytes;
        sample.sys_avail_commit_bytes = last_telemetry_.system.available_commit_bytes;
        sample.logical_bytes = rstats.logical_bytes;
        sample.resident_vram_bytes = rstats.resident_vram_bytes;
        sample.cold_ram_bytes = rstats.cold_ram_bytes;
        sample.tiled_virtual_bytes = rstats.tiled_virtual_bytes;
        sample.tiled_mapped_vram_bytes = rstats.tiled_mapped_vram_bytes;
        sample.pcie_uploaded_frame_bytes = tstats.frame_bytes_uploaded;
        sample.pcie_uploaded_total_bytes = tstats.total_bytes_uploaded;
        sample.pcie_skipped_total_bytes = tstats.total_bytes_skipped_by_diff;
        sample.demoted_this_frame = rep.demoted_resources;
        sample.total_demotions = rstats.total_demotions;
        sample.total_promotions = rstats.total_promotions;
        sample.overall_pressure = last_telemetry_.overall_pressure;
        profiler_.record(sample);
    }

    return rep;
}

} // namespace xuma
