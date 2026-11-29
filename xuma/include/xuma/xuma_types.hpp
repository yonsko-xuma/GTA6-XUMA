#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace xuma {

enum class Status : std::uint32_t {
    Ok = 0,
    InvalidArgument = 1,
    NotInitialized = 2,
    NoCompatibleAdapter = 3,
    DeviceCreationFailed = 4,
    QueryFailed = 5,
    UnsupportedFeature = 6,
    OutOfMemory = 7,
    DeviceRemoved = 8,
    InternalError = 9,
};

constexpr const char* status_to_string(Status s) noexcept {
    switch (s) {
        case Status::Ok: return "Ok";
        case Status::InvalidArgument: return "InvalidArgument";
        case Status::NotInitialized: return "NotInitialized";
        case Status::NoCompatibleAdapter: return "NoCompatibleAdapter";
        case Status::DeviceCreationFailed: return "DeviceCreationFailed";
        case Status::QueryFailed: return "QueryFailed";
        case Status::UnsupportedFeature: return "UnsupportedFeature";
        case Status::OutOfMemory: return "OutOfMemory";
        case Status::DeviceRemoved: return "DeviceRemoved";
        case Status::InternalError: return "InternalError";
    }
    return "Unknown";
}

enum class GpuVendor : std::uint32_t {
    Unknown = 0,
    Nvidia = 0x10DE,
    Amd = 0x1002,
    Intel = 0x8086,
    MicrosoftWarp = 0x1414,
};

constexpr const char* vendor_to_string(GpuVendor v) noexcept {
    switch (v) {
        case GpuVendor::Nvidia: return "NVIDIA";
        case GpuVendor::Amd: return "AMD";
        case GpuVendor::Intel: return "Intel";
        case GpuVendor::MicrosoftWarp: return "Microsoft WARP";
        case GpuVendor::Unknown: return "Unknown";
    }
    return "Unknown";
}

/// Logical memory tiers managed by XUMA.
enum class MemoryTier : std::uint8_t {
    VramLocal = 0,       ///< High-bandwidth dedicated GPU VRAM (RenderTargets, active textures, BVH)
    VramUploadReBar = 1, ///< CPU-writable VRAM via Resizable BAR (D3D12_HEAP_TYPE_GPU_UPLOAD)
    SystemCoherent = 2,  ///< Shared/staging RAM accessible by GPU over PCIe
    SystemBacking = 3,   ///< Cold system RAM backing evicted/streamed resources
};

/// Real-time memory pressure classification driving the Scheduler & Residency Controller.
enum class MemoryPressure : std::uint8_t {
    Normal = 0,   ///< Usage < 70% of budget
    Elevated = 1, ///< 70% <= Usage < 82% (begin gentle background eviction of cold resources)
    High = 2,     ///< 82% <= Usage < 92% (throttle promotions, evict LRU resources aggressively)
    Critical = 3, ///< Usage >= 92% or Windows commit headroom critically low (emergency trim)
};

constexpr const char* pressure_to_string(MemoryPressure p) noexcept {
    switch (p) {
        case MemoryPressure::Normal: return "Normal";
        case MemoryPressure::Elevated: return "Elevated";
        case MemoryPressure::High: return "High";
        case MemoryPressure::Critical: return "Critical";
    }
    return "Unknown";
}

/// Hardware class automatically derived from adapter capabilities.
enum class HardwareProfile : std::uint8_t {
    DiscreteLowVram = 0,  ///< <= 6 GB dedicated VRAM
    Discrete8GB = 1,      ///< 6..9 GB dedicated VRAM (e.g. RTX 4060 Ti 8 GB)
    Discrete12GB = 2,     ///< 9..14 GB dedicated VRAM
    Discrete16GBPlus = 3, ///< >= 14 GB dedicated VRAM
    IntegratedUma = 4,    ///< Physically unified APU/iGPU (UMA = true)
};

constexpr const char* profile_to_string(HardwareProfile p) noexcept {
    switch (p) {
        case HardwareProfile::DiscreteLowVram: return "DiscreteLowVram (<=6GB)";
        case HardwareProfile::Discrete8GB: return "Discrete8GB (8GB Class)";
        case HardwareProfile::Discrete12GB: return "Discrete12GB (12GB Class)";
        case HardwareProfile::Discrete16GBPlus: return "Discrete16GBPlus (16GB+ Class)";
        case HardwareProfile::IntegratedUma: return "IntegratedUMA (Shared SoC/APU)";
    }
    return "Unknown";
}

enum class AdapterPreference : std::uint8_t {
    HighPerformance = 0,
    MinimumPower = 1,
    SoftwareWarp = 2,
};

struct TdrSettings {
    bool has_level = false;
    std::uint32_t level = 3;      ///< Windows default: 3 (Recover)
    bool has_delay = false;
    std::uint32_t delay_sec = 2;  ///< Windows default: 2s
    bool has_ddi_delay = false;
    std::uint32_t ddi_delay_sec = 5; ///< Windows default: 5s
};

struct AdapterCapabilities {
    std::string name;
    GpuVendor vendor = GpuVendor::Unknown;
    std::uint32_t vendor_id = 0;
    std::uint32_t device_id = 0;
    std::uint32_t subsys_id = 0;
    std::uint32_t revision = 0;
    std::uint64_t luid = 0;

    std::uint64_t dedicated_vram_bytes = 0;
    std::uint64_t dedicated_sys_bytes = 0;
    std::uint64_t shared_sys_bytes = 0;

    bool is_software = false;
    bool is_uma = false;
    bool is_cache_coherent_uma = false;
    bool gpu_upload_heap_supported = false; ///< Resizable BAR / D3D12_HEAP_TYPE_GPU_UPLOAD
    bool cpu_avx2_supported = false;        ///< Runtime AVX2 SIMD support for 256B dirty-range diff

    std::uint32_t tiled_resources_tier = 0; ///< 0..4 (Tier 2+ enables 64 KiB partial residency)
    std::uint32_t resource_heap_tier = 1;   ///< 1 = segregated heaps, 2 = unified buffer+texture heaps
    std::uint32_t raytracing_tier = 0;      ///< 0 = none, 10 = 1.0, 11 = 1.1, 12 = 1.2
    std::uint32_t mesh_shader_tier = 0;     ///< 0 = none, 10 = Tier 1
    std::uint32_t max_feature_level = 0;    ///< D3D_FEATURE_LEVEL raw value
    TdrSettings tdr{};                      ///< Windows GraphicsDrivers TDR registry state
};

struct VideoMemorySegment {
    std::uint64_t budget_bytes = 0;
    std::uint64_t current_usage_bytes = 0;
    std::uint64_t available_for_reservation_bytes = 0;
    std::uint64_t current_reservation_bytes = 0;

    double usage_ratio() const noexcept {
        return budget_bytes > 0 ? static_cast<double>(current_usage_bytes) / static_cast<double>(budget_bytes) : 0.0;
    }
};

struct SystemMemorySnapshot {
    std::uint64_t total_physical_bytes = 0;
    std::uint64_t available_physical_bytes = 0;
    std::uint64_t total_commit_limit_bytes = 0;
    std::uint64_t available_commit_bytes = 0;
    std::uint64_t process_working_set_bytes = 0;
    std::uint64_t process_private_commit_bytes = 0;
    std::uint32_t logical_cpu_threads = 1;
};

struct MemoryTelemetrySnapshot {
    std::uint64_t frame_index = 0;
    VideoMemorySegment vram_local{};
    VideoMemorySegment vram_non_local{};
    SystemMemorySnapshot system{};
    MemoryPressure vram_pressure = MemoryPressure::Normal;
    MemoryPressure commit_pressure = MemoryPressure::Normal;
    MemoryPressure overall_pressure = MemoryPressure::Normal;
    bool budget_change_signaled = false;
};

/// Derived runtime orchestration policy computed by XumaContext for the active hardware.
struct MemoryPolicy {
    HardwareProfile profile = HardwareProfile::Discrete8GB;
    std::uint64_t vram_soft_limit_bytes = 0;    ///< Start demoting cold resources above this threshold
    std::uint64_t vram_hard_limit_bytes = 0;    ///< Block non-critical promotions above this threshold
    std::uint64_t vram_buffer_tier_cap_bytes = 0; ///< Dedicated VRAM cap for hot buffers (leaves >70% for RTs & textures)
    std::uint64_t vram_buffer_min_bytes = 65536;  ///< Min size (64 KiB) prioritized into fast VRAM tier
    std::uint64_t ram_backing_limit_bytes = 0;  ///< Max system RAM allowed for cold backing store
    std::uint64_t staging_ring_bytes = 0;       ///< Asynchronous Copy Queue staging ring size
    std::uint64_t pcie_budget_per_frame_bytes = 0; ///< Max bytes migrated per frame (anti-stutter)
    std::uint32_t eviction_grace_frames = 120;  ///< Hysteresis before demoting idle resources
    std::uint32_t eviction_grace_ms = 2000;     ///< Time-based hysteresis paired with eviction_grace_frames
    bool prefer_gpu_upload_rebar = false;
    bool enable_tiled_64k_streaming = false;
};

/// Schmitt-trigger Windows commit admission state (prevents pressure oscillation & OOM thrash).
struct CommitAdmissionState {
    bool host_pressured = false;        ///< Enters <=3GiB phys or <=4GiB commit; exits >=5GiB phys and >=6GiB commit
    bool critical_commit = false;       ///< Available commit < 1.5 GiB or recent E_OUTOFMEMORY cooldown
    bool allow_speculative_upload = true; ///< True when commit >= 512 MiB and outside OOM cooldown
    bool allow_staging_growth = true;     ///< True when commit >= 1024 MiB and outside OOM cooldown
    std::uint64_t backoff_until_ms = 0;
};

struct ContextConfig {
    AdapterPreference adapter_preference = AdapterPreference::HighPerformance;
    std::string adapter_name_filter;   ///< Optional case-insensitive substring (e.g. "4060", "radeon")
    bool enable_d3d12_debug_layer = false;
    bool request_vram_reservation = true; ///< Reserve target fraction of available VRAM via DXGI
    double reservation_fraction = 0.75;   ///< Fraction of AvailableForReservation to request (0.0..1.0)
    bool enable_profiler = true;          ///< Record per-frame memory & PCIe telemetry ring buffer

    /// Optional Engine Integration (External Attach Mode):
    /// Pass an existing host engine ID3D12Device* (and optionally IDXGIAdapter3* / queues).
    /// XUMA AddRefs on initialize() and Releases on shutdown() without destroying the host device.
    void* external_d3d12_device = nullptr;
    void* external_dxgi_adapter = nullptr;
    void* external_direct_queue = nullptr;
    void* external_copy_queue = nullptr;
    void* external_compute_queue = nullptr;
};

/// Classify VRAM pressure based on usage/budget ratio.
inline MemoryPressure classify_vram_pressure(std::uint64_t usage, std::uint64_t budget) noexcept {
    if (budget == 0) {
        return MemoryPressure::Normal;
    }
    const double ratio = static_cast<double>(usage) / static_cast<double>(budget);
    if (ratio >= 0.92) return MemoryPressure::Critical;
    if (ratio >= 0.82) return MemoryPressure::High;
    if (ratio >= 0.70) return MemoryPressure::Elevated;
    return MemoryPressure::Normal;
}

/// Classify Windows commit headroom pressure to avoid WDDM OOM / TDR.
inline MemoryPressure classify_commit_pressure(std::uint64_t available_commit_bytes) noexcept {
    constexpr std::uint64_t kGiB = 1024ULL * 1024ULL * 1024ULL;
    if (available_commit_bytes < 2ULL * kGiB) return MemoryPressure::Critical;
    if (available_commit_bytes < 4ULL * kGiB) return MemoryPressure::High;
    if (available_commit_bytes < 8ULL * kGiB) return MemoryPressure::Elevated;
    return MemoryPressure::Normal;
}

inline MemoryPressure max_pressure(MemoryPressure a, MemoryPressure b) noexcept {
    return static_cast<std::uint8_t>(a) >= static_cast<std::uint8_t>(b) ? a : b;
}

} // namespace xuma
