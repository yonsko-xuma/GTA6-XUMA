#include "xuma/xuma_core.hpp"

#include <iomanip>
#include <iostream>

namespace {

double to_mib(std::uint64_t bytes) noexcept {
    return static_cast<double>(bytes) / (1024.0 * 1024.0);
}

double to_gib(std::uint64_t bytes) noexcept {
    return static_cast<double>(bytes) / (1024.0 * 1024.0 * 1024.0);
}

const char* rt_tier_str(std::uint32_t t) noexcept {
    switch (t) {
        case 0: return "Not Supported";
        case 10: return "Tier 1.0";
        case 11: return "Tier 1.1";
        case 12: return "Tier 1.2";
        default: return "Extended";
    }
}

} // namespace

int main() {
    std::cout << "====================================================================\n";
    std::cout << "  XUMA (Xbox Unified Memory Architecture) - Stage 1 Hardware Diag\n";
    std::cout << "====================================================================\n\n";

    const auto adapters = xuma::DeviceManager::enumerate_adapters(false);
    std::cout << "[Adapters Detected: " << adapters.size() << "]\n";
    for (std::size_t i = 0; i < adapters.size(); ++i) {
        const auto& a = adapters[i];
        std::cout << "  #" << i << " " << a.name
                  << " (" << xuma::vendor_to_string(a.vendor)
                  << " 0x" << std::hex << a.vendor_id << ":0x" << a.device_id << std::dec << ")"
                  << " | Dedicated VRAM: " << std::fixed << std::setprecision(0) << to_mib(a.dedicated_vram_bytes) << " MiB"
                  << " | Shared Sys: " << to_mib(a.shared_sys_bytes) << " MiB\n";
    }

    xuma::XumaContext ctx;
    xuma::ContextConfig cfg{};
    cfg.request_vram_reservation = true;
    cfg.reservation_fraction = 0.75;

    const xuma::Status init_st = ctx.initialize(cfg);
    if (init_st != xuma::Status::Ok) {
        std::cerr << "[ERROR] XumaContext::initialize failed: " << xuma::status_to_string(init_st) << "\n";
        return 1;
    }

    xuma::MemoryTelemetrySnapshot snap{};
    const xuma::Status frame_st = ctx.begin_frame(snap);
    if (frame_st != xuma::Status::Ok) {
        std::cerr << "[ERROR] XumaContext::begin_frame failed: " << xuma::status_to_string(frame_st) << "\n";
        return 1;
    }

    const auto& caps = ctx.capabilities();
    const auto& pol = ctx.active_policy();

    std::cout << "\n[Active DirectX 12 Device Capabilities]\n";
    std::cout << "  GPU Name               : " << caps.name << "\n";
    std::cout << "  Vendor                 : " << xuma::vendor_to_string(caps.vendor) << "\n";
    std::cout << "  Hardware Profile       : " << xuma::profile_to_string(pol.profile) << "\n";
    std::cout << "  Physical UMA           : " << (caps.is_uma ? "Yes" : "No (Discrete dGPU)")
              << (caps.is_cache_coherent_uma ? " [Cache-Coherent]" : "") << "\n";
    std::cout << "  ReBAR / GPU Upload Heap: " << (caps.gpu_upload_heap_supported ? "Supported" : "Not Available (Copy Queue fallback)") << "\n";
    std::cout << "  Tiled Resources Tier   : Tier " << caps.tiled_resources_tier
              << (caps.tiled_resources_tier >= 2 ? " (64 KiB Partial Streaming Ready)" : "") << "\n";
    std::cout << "  Resource Heap Tier     : Tier " << caps.resource_heap_tier << "\n";
    std::cout << "  Raytracing (DXR)       : " << rt_tier_str(caps.raytracing_tier) << "\n";
    std::cout << "  Mesh Shaders           : " << (caps.mesh_shader_tier >= 10 ? "Tier 1" : "Not Supported") << "\n";
    std::cout << "  CPU SIMD Diff Engine   : " << (caps.cpu_avx2_supported ? "AVX2 (256 B/iter fast-path)" : "Scalar fallback") << "\n";
    std::cout << "  Windows GPU TDR Config : Level=" << (caps.tdr.has_level ? std::to_string(caps.tdr.level) : "default(3)")
              << " | TdrDelay=" << (caps.tdr.has_delay ? std::to_string(caps.tdr.delay_sec) + "s" : "default(2s)")
              << " | TdrDdiDelay=" << (caps.tdr.has_ddi_delay ? std::to_string(caps.tdr.ddi_delay_sec) + "s" : "default(5s)") << "\n";
    if (!caps.tdr.has_delay || caps.tdr.delay_sec <= 2) {
        std::cout << "  [TDR NOTE] TdrDelay is 2s default; raising TdrDelay to 10-15s prevents false GPU resets on heavy world streaming frames.\n";
    }

    std::cout << "\n[Live Memory Telemetry - Frame #" << snap.frame_index << "]\n";
    std::cout << std::fixed << std::setprecision(1);
    std::cout << "  VRAM Local Usage/Budget: " << to_mib(snap.vram_local.current_usage_bytes) << " / "
              << to_mib(snap.vram_local.budget_bytes) << " MiB (" << (snap.vram_local.usage_ratio() * 100.0) << "%)\n";
    std::cout << "  VRAM Reservation       : " << to_mib(snap.vram_local.current_reservation_bytes) << " MiB reserved"
              << " (Avail: " << to_mib(snap.vram_local.available_for_reservation_bytes) << " MiB)\n";
    std::cout << "  VRAM Shared (Non-Local): " << to_mib(snap.vram_non_local.current_usage_bytes) << " / "
              << to_mib(snap.vram_non_local.budget_bytes) << " MiB\n";
    std::cout << "  System Physical RAM    : " << to_gib(snap.system.available_physical_bytes) << " / "
              << to_gib(snap.system.total_physical_bytes) << " GiB free (" << snap.system.logical_cpu_threads << " CPU threads)\n";
    std::cout << "  Windows Commit Free    : " << to_gib(snap.system.available_commit_bytes) << " / "
              << to_gib(snap.system.total_commit_limit_bytes) << " GiB\n";
    std::cout << "  Process Private Commit : " << to_mib(snap.system.process_private_commit_bytes) << " MiB\n";
    std::cout << "  Pressure Status        : VRAM=" << xuma::pressure_to_string(snap.vram_pressure)
              << " | Commit=" << xuma::pressure_to_string(snap.commit_pressure)
              << " | Overall=" << xuma::pressure_to_string(snap.overall_pressure) << "\n";

    const auto& adm = ctx.commit_admission();
    std::cout << "\n[Derived XUMA Orchestration Policy]\n";
    std::cout << "  VRAM Soft Limit        : " << to_mib(pol.vram_soft_limit_bytes) << " MiB (begin LRU demotion)\n";
    std::cout << "  VRAM Hard Limit        : " << to_mib(pol.vram_hard_limit_bytes) << " MiB (block non-critical promotion)\n";
    std::cout << "  VRAM Buffer Tier Cap   : " << to_mib(pol.vram_buffer_tier_cap_bytes) << " MiB (min " << (pol.vram_buffer_min_bytes >> 10) << " KiB; protects >75% VRAM for RTs/Textures)\n";
    std::cout << "  Cold RAM Backing Cap   : " << to_gib(pol.ram_backing_limit_bytes) << " GiB (commit-safe)\n";
    std::cout << "  Commit Admission Guard : Pressured=" << (adm.host_pressured ? "Yes" : "No")
              << " | Critical=" << (adm.critical_commit ? "Yes" : "No")
              << " | SpeculativeUpload=" << (adm.allow_speculative_upload ? "Open" : "Throttled")
              << " | StagingGrowth=" << (adm.allow_staging_growth ? "Open" : "ReuseOnly") << "\n";
    std::cout << "  Async Staging Ring     : " << to_mib(pol.staging_ring_bytes) << " MiB\n";
    std::cout << "  PCIe Cap / Frame       : " << to_mib(pol.pcie_budget_per_frame_bytes) << " MiB/frame\n";
    std::cout << "  Eviction Hysteresis    : " << pol.eviction_grace_frames << " frames / " << pol.eviction_grace_ms << " ms\n";
    std::cout << "  Prefer ReBAR Upload    : " << (pol.prefer_gpu_upload_rebar ? "Yes" : "No") << "\n";
    std::cout << "  64 KiB Tiled Streaming : " << (pol.enable_tiled_64k_streaming ? "Enabled" : "Disabled") << "\n";
    std::cout << "====================================================================\n";
    return 0;
}
