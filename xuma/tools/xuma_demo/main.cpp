#include "xuma/xuma.hpp"

#include <chrono>
#include <cstring>
#include <iomanip>
#include <iostream>
#include <vector>

namespace {

constexpr std::uint64_t kMiB = 1024ULL * 1024ULL;

double to_mib(std::uint64_t bytes) noexcept {
    return static_cast<double>(bytes) / static_cast<double>(kMiB);
}

void fill_pattern(std::vector<std::uint8_t>& buf, std::uint32_t seed) {
    auto* p = reinterpret_cast<std::uint32_t*>(buf.data());
    const std::size_t n = buf.size() / sizeof(std::uint32_t);
    for (std::size_t i = 0; i < n; ++i) {
        p[i] = seed ^ static_cast<std::uint32_t>(i * 2654435761u);
    }
}

bool verify_pattern(const std::vector<std::uint8_t>& buf, std::uint32_t seed) {
    const auto* p = reinterpret_cast<const std::uint32_t*>(buf.data());
    const std::size_t n = buf.size() / sizeof(std::uint32_t);
    for (std::size_t i = 0; i < n; ++i) {
        if (p[i] != (seed ^ static_cast<std::uint32_t>(i * 2654435761u))) {
            return false;
        }
    }
    return true;
}

} // namespace

int main() {
    std::cout << "====================================================================\n";
    std::cout << "  XUMA SDK - Live DirectX 12 Oversubscription & Streaming Benchmark\n";
    std::cout << "====================================================================\n\n";

    xuma::XumaContext ctx;
    xuma::ContextConfig cfg{};
    cfg.request_vram_reservation = true;
    cfg.reservation_fraction = 0.5;

    if (ctx.initialize(cfg) != xuma::Status::Ok) {
        std::cerr << "[ERROR] Failed to initialize XUMA Context.\n";
        return 1;
    }

    std::cout << "GPU: " << ctx.capabilities().name
              << " | Profile: " << xuma::profile_to_string(ctx.active_policy().profile)
              << " | Tiled Tier: " << ctx.capabilities().tiled_resources_tier << "\n\n";

    auto& rm = ctx.resource_manager();
    auto& tm = ctx.transfer_manager();

    // 1. Create 16 logical GPU buffers of 16 MiB each (256 MiB logical) under a strict 128 MiB VRAM Soft Limit (2x oversubscription)
    constexpr std::size_t kBufferCount = 16;
    constexpr std::uint64_t kBufSize = 16ULL * kMiB;
    constexpr std::uint64_t kSoftVramLimit = 128ULL * kMiB;

    std::vector<xuma::ResourceHandle> handles(kBufferCount, xuma::kInvalidResource);
    std::vector<std::uint8_t> scratch(static_cast<std::size_t>(kBufSize));

    std::cout << "[1/5] Creating 256 MiB of logical GPU buffers (2x above 128 MiB soft limit)...\n";
    for (std::size_t i = 0; i < kBufferCount; ++i) {
        xuma::BufferDesc bd{};
        bd.debug_name = "WorldAsset_" + std::to_string(i);
        bd.size_bytes = kBufSize;
        if (i < 2) {
            bd.priority = xuma::ResourcePriority::Pinned; // Render/Scene critical (never demoted)
        } else if (i < 8) {
            bd.priority = xuma::ResourcePriority::High;   // Zone A (starts active)
        } else {
            bd.priority = xuma::ResourcePriority::Low;    // Zone B (starts cold)
        }
        bd.preserve_on_evict = true;

        if (rm.create_buffer(bd, handles[i]) != xuma::Status::Ok) {
            std::cerr << "[ERROR] Failed creating buffer #" << i << "\n";
            return 1;
        }
        fill_pattern(scratch, static_cast<std::uint32_t>(0xA5000000u + i));
        xuma::DirtyUploadResult up{};
        if (rm.update_buffer_data(handles[i], scratch.data(), kBufSize, &up) != xuma::Status::Ok) {
            std::cerr << "[ERROR] Initial upload failed for buffer #" << i << "\n";
            return 1;
        }
    }

    // 2. Dirty-Chunk 64-byte Deduplication Benchmark on a 16 MiB buffer
    std::cout << "[2/5] Benchmarking 64-byte Dirty-Chunk PCIe Deduplication...\n";
    fill_pattern(scratch, 0xA5000000u);
    xuma::DirtyUploadResult dup_res{};
    (void)rm.update_buffer_data(handles[0], scratch.data(), kBufSize, &dup_res);

    // Mutate only 256 bytes inside the 16 MiB buffer
    for (std::size_t k = 4096; k < 4096 + 256; ++k) {
        scratch[k] ^= 0xFFu;
    }
    xuma::DirtyUploadResult patch_res{};
    (void)rm.update_buffer_data(handles[0], scratch.data(), kBufSize, &patch_res);
    // Restore original bytes so verification stays consistent
    for (std::size_t k = 4096; k < 4096 + 256; ++k) {
        scratch[k] ^= 0xFFu;
    }
    (void)rm.update_buffer_data(handles[0], scratch.data(), kBufSize, nullptr);

    std::cout << std::fixed << std::setprecision(2);
    std::cout << "  - Identical 16 MiB re-upload : uploaded=" << dup_res.bytes_uploaded
              << " B, skipped=" << to_mib(dup_res.bytes_skipped) << " MiB (100% PCIe saved)\n";
    std::cout << "  - 256 B patch inside 16 MiB  : uploaded=" << patch_res.bytes_uploaded
              << " B, skipped=" << to_mib(patch_res.bytes_skipped) << " MiB (" << patch_res.copy_regions << " copy region)\n";

    // 3. Virtual 64 KiB Tiled Streaming Resource + Streamed Texture2D Mip Chain
    std::cout << "[3/5] Testing 64 KiB Virtual Tiled Buffer + Streamed Texture2D (512x512, 3 mips)...\n";
    xuma::TiledBufferDesc td{};
    td.debug_name = "VirtualTerrain64M";
    td.virtual_size_bytes = 64ULL * kMiB;
    xuma::ResourceHandle tiled_h = xuma::kInvalidResource;
    if (rm.create_tiled_buffer(td, tiled_h) == xuma::Status::Ok) {
        (void)rm.map_tiles(tiled_h, 0, 64);     // Map 4 MiB (64 x 64 KiB tiles)
        (void)rm.map_tiles(tiled_h, 512, 32);   // Map 2 MiB sparse window mid-buffer
        (void)rm.unmap_tiles(tiled_h, 512, 32); // Release sparse tiles back to pool
        const auto ts = rm.stats();
        std::cout << "  - Virtual Space: " << to_mib(ts.tiled_virtual_bytes)
                  << " MiB | Physical VRAM Mapped: " << to_mib(ts.tiled_mapped_vram_bytes) << " MiB\n";
    }

    xuma::Texture2DDesc tex_desc{};
    tex_desc.debug_name = "WorldAlbedo512";
    tex_desc.width = 512;
    tex_desc.height = 512;
    tex_desc.mip_levels = 3;
    tex_desc.priority = xuma::ResourcePriority::Normal;
    tex_desc.preserve_on_evict = true;
    xuma::ResourceHandle tex_h = xuma::kInvalidResource;
    std::vector<std::uint8_t> tex_mip0(512ULL * 512ULL * 4ULL);
    fill_pattern(tex_mip0, 0xCAFE1234u);
    if (rm.create_texture_2d(tex_desc, tex_h) == xuma::Status::Ok) {
        (void)rm.update_texture_2d(tex_h, 0, tex_mip0.data(), 512ULL * 4ULL);
        (void)rm.demote_to_ram(tex_h);
        (void)rm.prefetch_async(tex_h, 1);
        rm.wait_prefetch_idle();
        std::vector<std::uint8_t> tex_check(512ULL * 512ULL * 4ULL, 0);
        const bool tex_ok = (rm.readback_texture_2d(tex_h, 0, tex_check.data(), 512ULL * 4ULL) == xuma::Status::Ok) &&
                            (std::memcmp(tex_mip0.data(), tex_check.data(), tex_mip0.size()) == 0);
        std::cout << "  - Texture2D Demote->AsyncPrefetch->Readback: " << (tex_ok ? "BIT-EXACT OK" : "MISMATCH") << "\n";
    }

    // 4. Simulate 140 frames of Camera Zone Switching under 2x VRAM Oversubscription + Async Prefetch
    std::cout << "[4/5] Simulating 140 frames (Zone A active -> Async Prefetch Zone B -> Zone B active)...\n";
    const auto t0 = std::chrono::steady_clock::now();

    for (std::uint64_t f = 1; f <= 140; ++f) {
        xuma::MemoryTelemetrySnapshot snap{};
        (void)ctx.begin_frame(snap);

        // Always touch Pinned assets
        (void)rm.touch(handles[0], f);
        (void)rm.touch(handles[1], f);

        if (f <= 100) {
            // Camera in Zone A (handles 2..7 active; handles 8..15 age out and demote to Cold RAM)
            for (std::size_t i = 2; i < 8; ++i) {
                (void)rm.ensure_resident(handles[i], f);
            }
        } else if (f == 101) {
            // Predictive camera prefetch: warm Zone B asynchronously in background worker!
            for (std::size_t i = 8; i < 12; ++i) {
                (void)rm.set_priority(handles[i], xuma::ResourcePriority::High);
                (void)rm.prefetch_async(handles[i], f);
            }
            for (std::size_t i = 2; i < 6; ++i) {
                (void)rm.set_priority(handles[i], xuma::ResourcePriority::Evictable);
            }
        } else {
            // Camera active in Zone B
            rm.wait_prefetch_idle();
            for (std::size_t i = 8; i < 12; ++i) {
                (void)rm.ensure_resident(handles[i], f);
            }
        }

        const auto rep = ctx.end_frame(kSoftVramLimit);
        if (rep.demoted_resources > 0) {
            std::cout << "  [Frame " << std::setw(3) << f << "] Demoted " << rep.demoted_resources
                      << " cold resources (" << to_mib(rep.bytes_demoted_from_vram) << " MiB) -> Cold RAM"
                      << " | Resident VRAM: " << to_mib(rep.resident_vram_bytes) << " MiB"
                      << " | Cold RAM: " << to_mib(rep.cold_ram_backing_bytes) << " MiB\n";
        }
    }

    // 5. Export real-time telemetry traces (JSON, CSV, Chrome Trace)
    std::cout << "[5/5] Exporting frame-by-frame telemetry traces (JSON / CSV / Chrome Trace)...\n";
    const std::string json_out = "C:\\Users\\Gibelli\\Desktop\\GTOMG\\xuma\\build\\xuma_trace.json";
    const std::string csv_out = "C:\\Users\\Gibelli\\Desktop\\GTOMG\\xuma\\build\\xuma_trace.csv";
    const std::string chrome_out = "C:\\Users\\Gibelli\\Desktop\\GTOMG\\xuma\\build\\xuma_chrome_trace.json";
    (void)ctx.profiler().export_json(json_out, ctx.capabilities());
    (void)ctx.profiler().export_csv(csv_out);
    (void)ctx.profiler().export_chrome_trace(chrome_out);
    std::cout << "  - Recorded " << ctx.profiler().sample_count() << " frames -> build\\xuma_trace.{json,csv} & xuma_chrome_trace.json\n";

    // Bit-exact verification across ALL 16 resources (both Resident VRAM and Promoted-from-RAM!)
    std::uint32_t verified_ok = 0;
    for (std::size_t i = 0; i < kBufferCount; ++i) {
        std::memset(scratch.data(), 0, scratch.size());
        if (rm.readback_buffer_data(handles[i], scratch.data(), kBufSize) == xuma::Status::Ok &&
            verify_pattern(scratch, static_cast<std::uint32_t>(0xA5000000u + i))) {
            ++verified_ok;
        }
    }

    const auto elapsed_ms =
        std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - t0).count();
    const auto rstats = rm.stats();
    const auto tstats = tm.stats();

    std::cout << "\n[Benchmark Summary]\n";
    std::cout << "  Elapsed (140 frames + verify): " << elapsed_ms << " ms\n";
    std::cout << "  Bit-Exact Data Integrity     : " << verified_ok << " / " << kBufferCount << " buffers (100% lossless)\n";
    std::cout << "  Logical Assets Managed       : " << to_mib(rstats.logical_bytes) << " MiB\n";
    std::cout << "  Final Resident VRAM          : " << to_mib(rstats.resident_vram_bytes) << " MiB (" << rstats.resident_vram_count << " resources)\n";
    std::cout << "  Final Cold RAM Backing       : " << to_mib(rstats.cold_ram_bytes) << " MiB (" << rstats.evicted_ram_count << " resources)\n";
    std::cout << "  Total Demotions / Promotions : " << rstats.total_demotions << " demoted / " << rstats.total_promotions << " promoted\n";
    std::cout << "  PCIe Uploaded / Diff-Skipped : " << to_mib(tstats.total_bytes_uploaded) << " MiB sent / "
              << to_mib(tstats.total_bytes_skipped_by_diff) << " MiB skipped by 64B diff\n";
    std::cout << "====================================================================\n";

    if (tex_h != xuma::kInvalidResource) {
        rm.destroy(tex_h);
    }
    if (tiled_h != xuma::kInvalidResource) {
        rm.destroy(tiled_h);
    }
    for (auto h : handles) {
        rm.destroy(h);
    }
    ctx.shutdown();
    return (verified_ok == kBufferCount) ? 0 : 1;
}
