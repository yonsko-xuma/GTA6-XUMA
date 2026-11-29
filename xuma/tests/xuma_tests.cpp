#include "xuma/xuma.hpp"
#include "xuma/xuma_c.h"

#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <wrl/client.h>

#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <vector>

namespace {

int g_failures = 0;

void expect(bool cond, const char* expr, int line) {
    if (!cond) {
        std::cerr << "[FAIL] line " << line << ": " << expr << "\n";
        ++g_failures;
    }
}

#define XUMA_EXPECT(x) expect((x), #x, __LINE__)

void test_pressure_classification() {
    using namespace xuma;
    XUMA_EXPECT(classify_vram_pressure(500, 1000) == MemoryPressure::Normal);
    XUMA_EXPECT(classify_vram_pressure(700, 1000) == MemoryPressure::Elevated);
    XUMA_EXPECT(classify_vram_pressure(820, 1000) == MemoryPressure::High);
    XUMA_EXPECT(classify_vram_pressure(920, 1000) == MemoryPressure::Critical);

    constexpr std::uint64_t kGiB = 1024ULL * 1024ULL * 1024ULL;
    XUMA_EXPECT(classify_commit_pressure(16ULL * kGiB) == MemoryPressure::Normal);
    XUMA_EXPECT(classify_commit_pressure(6ULL * kGiB) == MemoryPressure::Elevated);
    XUMA_EXPECT(classify_commit_pressure(3ULL * kGiB) == MemoryPressure::High);
    XUMA_EXPECT(classify_commit_pressure(1ULL * kGiB) == MemoryPressure::Critical);
    XUMA_EXPECT(max_pressure(MemoryPressure::Normal, MemoryPressure::High) == MemoryPressure::High);
}

void test_hardware_policy_derivation() {
    using namespace xuma;
    constexpr std::uint64_t kGiB = 1024ULL * 1024ULL * 1024ULL;

    AdapterCapabilities rtx4060{};
    rtx4060.name = "NVIDIA GeForce RTX 4060 Ti";
    rtx4060.vendor = GpuVendor::Nvidia;
    rtx4060.dedicated_vram_bytes = 7949ULL * 1024ULL * 1024ULL;
    rtx4060.tiled_resources_tier = 4;
    rtx4060.gpu_upload_heap_supported = true;

    MemoryTelemetrySnapshot snap{};
    snap.vram_local.budget_bytes = 6750ULL * 1024ULL * 1024ULL;
    snap.system.total_physical_bytes = 32ULL * kGiB;
    snap.system.available_commit_bytes = 20ULL * kGiB;

    const MemoryPolicy pol = XumaContext::derive_policy(rtx4060, snap);
    XUMA_EXPECT(pol.profile == HardwareProfile::Discrete8GB);
    XUMA_EXPECT(pol.vram_soft_limit_bytes < pol.vram_hard_limit_bytes);
    XUMA_EXPECT(pol.vram_hard_limit_bytes < snap.vram_local.budget_bytes);
    XUMA_EXPECT(pol.enable_tiled_64k_streaming);
    XUMA_EXPECT(pol.prefer_gpu_upload_rebar);

    AdapterCapabilities apu{};
    apu.is_uma = true;
    apu.dedicated_vram_bytes = 512ULL * 1024ULL * 1024ULL;
    XUMA_EXPECT(XumaContext::classify_hardware(apu) == HardwareProfile::IntegratedUma);
}

void test_tlsf_allocator_stress() {
    using namespace xuma;
    constexpr std::uint64_t kCap = 64ULL * 1024ULL * 1024ULL;
    TlsfAllocator tlsf(kCap);

    std::vector<TlsfBlockHandle> blocks;
    blocks.reserve(2000);

    // Allocate 2000 varied blocks with different alignments (256 B .. 64 KiB)
    for (int i = 0; i < 2000; ++i) {
        const std::uint64_t sz = 512ULL + static_cast<std::uint64_t>((i * 131) % 16384);
        const std::uint64_t align = (i % 7 == 0) ? 65536ULL : ((i % 3 == 0) ? 4096ULL : 256ULL);
        const TlsfBlockHandle h = tlsf.allocate(sz, align);
        XUMA_EXPECT(h.valid());
        XUMA_EXPECT((h.offset % align) == 0);
        XUMA_EXPECT(h.size >= sz);
        blocks.push_back(h);
    }

    // Free odd indices first to create checkerboard fragmentation
    for (std::size_t i = 1; i < blocks.size(); i += 2) {
        XUMA_EXPECT(tlsf.free(blocks[i]));
    }
    // Re-allocate into holes
    for (std::size_t i = 1; i < blocks.size(); i += 2) {
        blocks[i] = tlsf.allocate(4096ULL, 256ULL);
        XUMA_EXPECT(blocks[i].valid());
    }
    // Free everything and verify 100% coalescing back to a single 64 MiB free block
    for (const auto& h : blocks) {
        XUMA_EXPECT(tlsf.free(h));
    }

    const TlsfStats st = tlsf.stats();
    XUMA_EXPECT(st.live_allocations == 0);
    XUMA_EXPECT(st.used_bytes == 0);
    XUMA_EXPECT(st.free_bytes == kCap);
    XUMA_EXPECT(st.free_block_count == 1);
    XUMA_EXPECT(st.largest_free_block_bytes == kCap);
}

void test_sync_and_memory_manager_live() {
    using namespace xuma;
    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize() == Status::Ok);

    // Multi-queue fence signaling + cross-queue GPU wait + deferred retirement
    FencePoint copy_pt{};
    XUMA_EXPECT(ctx.sync_manager().signal(QueueType::Copy, copy_pt) == Status::Ok);
    XUMA_EXPECT(ctx.sync_manager().gpu_wait(QueueType::Direct, copy_pt) == Status::Ok);

    bool retired_ran = false;
    ctx.sync_manager().defer_until_all_queues([&retired_ran]() { retired_ran = true; });
    XUMA_EXPECT(ctx.sync_manager().wait_idle(5000) == Status::Ok);
    XUMA_EXPECT(retired_ran);

    // Allocate VRAM + Evict/MakeResident on a Low residency class pool
    MemoryBlock blk{};
    XUMA_EXPECT(ctx.memory_manager().allocate(MemoryTier::VramLocal, ResidencyClass::Low, 1024 * 1024, 65536, blk) == Status::Ok);
    XUMA_EXPECT(blk.valid());
    XUMA_EXPECT(ctx.memory_manager().is_pool_resident(blk.pool_id));

    XUMA_EXPECT(ctx.memory_manager().evict_pool(blk.pool_id) == Status::Ok);
    XUMA_EXPECT(!ctx.memory_manager().is_pool_resident(blk.pool_id));

    XUMA_EXPECT(ctx.memory_manager().make_pool_resident(blk.pool_id) == Status::Ok);
    XUMA_EXPECT(ctx.memory_manager().is_pool_resident(blk.pool_id));

    ctx.memory_manager().free_immediate(blk);
    XUMA_EXPECT(ctx.memory_manager().trim_empty_pools() >= 1);
    ctx.shutdown();
}

void test_transfer_dirty_diff_and_residency_roundtrip() {
    using namespace xuma;
    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize() == Status::Ok);

    auto& rm = ctx.resource_manager();
    constexpr std::uint64_t kSize = 4ULL * 1024ULL * 1024ULL; // 4 MiB

    BufferDesc bd{};
    bd.debug_name = "TestRoundtrip4M";
    bd.size_bytes = kSize;
    bd.priority = ResourcePriority::Normal;
    bd.preserve_on_evict = true;

    ResourceHandle h = kInvalidResource;
    XUMA_EXPECT(rm.create_buffer(bd, h) == Status::Ok);
    XUMA_EXPECT(rm.residency_state(h) == ResourceResidencyState::ResidentVram);

    std::vector<std::uint8_t> src(static_cast<std::size_t>(kSize));
    for (std::size_t i = 0; i < src.size(); ++i) {
        src[i] = static_cast<std::uint8_t>((i * 37u + 13u) & 0xFFu);
    }

    // First upload: all 4 MiB uploaded
    DirtyUploadResult up1{};
    XUMA_EXPECT(rm.update_buffer_data(h, src.data(), kSize, &up1) == Status::Ok);
    XUMA_EXPECT(up1.bytes_uploaded == kSize);
    XUMA_EXPECT(up1.bytes_skipped == 0);

    // Second upload (identical): 0 bytes uploaded, 4 MiB skipped!
    DirtyUploadResult up2{};
    XUMA_EXPECT(rm.update_buffer_data(h, src.data(), kSize, &up2) == Status::Ok);
    XUMA_EXPECT(up2.bytes_uploaded == 0);
    XUMA_EXPECT(up2.bytes_skipped == kSize);

    // Third upload (128 bytes mutated): only 128 bytes uploaded!
    for (std::size_t i = 1024; i < 1024 + 128; ++i) {
        src[i] ^= 0x5Au;
    }
    DirtyUploadResult up3{};
    XUMA_EXPECT(rm.update_buffer_data(h, src.data(), kSize, &up3) == Status::Ok);
    XUMA_EXPECT(up3.bytes_uploaded == 128);
    XUMA_EXPECT(up3.bytes_skipped == kSize - 128);

    // Demote VRAM -> Cold System RAM
    XUMA_EXPECT(rm.demote_to_ram(h) == Status::Ok);
    XUMA_EXPECT(rm.residency_state(h) == ResourceResidencyState::EvictedToRam);
    XUMA_EXPECT(rm.native_resource(h) == nullptr);

    // Promote Cold System RAM -> VRAM and verify bit-exact readback from GPU!
    FencePoint ready{};
    XUMA_EXPECT(rm.ensure_resident(h, 5, &ready) == Status::Ok);
    XUMA_EXPECT(rm.residency_state(h) == ResourceResidencyState::ResidentVram);
    XUMA_EXPECT(rm.native_resource(h) != nullptr);

    std::vector<std::uint8_t> check(static_cast<std::size_t>(kSize), 0);
    XUMA_EXPECT(rm.readback_buffer_data(h, check.data(), kSize) == Status::Ok);
    XUMA_EXPECT(std::memcmp(src.data(), check.data(), src.size()) == 0);

    // Texture2D placed allocation smoke test
    Texture2DDesc td{};
    td.debug_name = "TestTex1024";
    td.width = 1024;
    td.height = 1024;
    td.mip_levels = 4;
    ResourceHandle th = kInvalidResource;
    XUMA_EXPECT(rm.create_texture_2d(td, th) == Status::Ok);
    XUMA_EXPECT(rm.native_resource(th) != nullptr);

    // 64 KiB Tiled Streaming Buffer map/unmap test
    if (ctx.capabilities().tiled_resources_tier >= 1) {
        TiledBufferDesc tbd{};
        tbd.debug_name = "TestTiled16M";
        tbd.virtual_size_bytes = 16ULL * 1024ULL * 1024ULL;
        ResourceHandle tiled = kInvalidResource;
        XUMA_EXPECT(rm.create_tiled_buffer(tbd, tiled) == Status::Ok);
        XUMA_EXPECT(rm.map_tiles(tiled, 0, 16) == Status::Ok);
        XUMA_EXPECT(rm.stats().tiled_mapped_vram_bytes == 16ULL * 65536ULL);
        XUMA_EXPECT(rm.unmap_tiles(tiled, 8, 8) == Status::Ok);
        XUMA_EXPECT(rm.stats().tiled_mapped_vram_bytes == 8ULL * 65536ULL);
        rm.destroy(tiled);
    }

    rm.destroy(th);
    rm.destroy(h);
    ctx.shutdown();
}

void test_c_abi_full_lifecycle() {
    XumaInitDesc desc{};
    desc.request_vram_reservation = 1;
    desc.reservation_fraction = 0.5;

    XumaContextHandle* handle = nullptr;
    XUMA_EXPECT(xuma_create(&desc, &handle) == 0);
    XUMA_EXPECT(handle != nullptr);

    XumaHardwareInfoC hw{};
    XUMA_EXPECT(xuma_get_hardware_info(handle, &hw) == 0);
    XUMA_EXPECT(std::strlen(hw.adapter_name) > 0);
    XUMA_EXPECT(hw.dedicated_vram_bytes > 0);

    XumaTelemetryC tele{};
    XUMA_EXPECT(xuma_begin_frame(handle, &tele) == 0);
    XUMA_EXPECT(tele.frame_index == 1);

    XumaBufferDescC bd{};
    bd.debug_name_utf8 = "CAbiBuf";
    bd.size_bytes = 262144;
    bd.priority = 3;
    bd.preserve_on_evict = 1;

    XumaResourceHandleC buf = 0;
    XUMA_EXPECT(xuma_create_buffer(handle, &bd, &buf) == 0);
    XUMA_EXPECT(buf != 0);

    std::vector<std::uint8_t> payload(262144, 0xAB);
    uint64_t up_b = 0, skip_b = 0;
    XUMA_EXPECT(xuma_update_buffer(handle, buf, payload.data(), payload.size(), &up_b, &skip_b) == 0);
    XUMA_EXPECT(up_b == payload.size());

    XUMA_EXPECT(xuma_demote_to_ram(handle, buf) == 0);
    XUMA_EXPECT(xuma_ensure_resident(handle, buf) == 0);

    std::vector<std::uint8_t> rb(262144, 0);
    XUMA_EXPECT(xuma_readback_buffer(handle, buf, rb.data(), rb.size()) == 0);
    XUMA_EXPECT(std::memcmp(payload.data(), rb.data(), payload.size()) == 0);

    XumaResidencyReportC rep{};
    XUMA_EXPECT(xuma_end_frame(handle, 0, &rep) == 0);

    xuma_destroy_resource(handle, buf);
    xuma_destroy(handle);
}

void test_external_d3d12_attach_mode() {
    using namespace xuma;
    using Microsoft::WRL::ComPtr;

    // Simulate a host game engine (Unreal / Unity / custom DX12) that owns its own Device + Direct Queue
    ComPtr<IDXGIFactory6> factory;
    XUMA_EXPECT(SUCCEEDED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory))));

    ComPtr<IDXGIAdapter1> adapter;
    XUMA_EXPECT(SUCCEEDED(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter))));

    ComPtr<ID3D12Device> host_device;
    XUMA_EXPECT(SUCCEEDED(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&host_device))));

    D3D12_COMMAND_QUEUE_DESC qd{};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> host_direct_queue;
    XUMA_EXPECT(SUCCEEDED(host_device->CreateCommandQueue(&qd, IID_PPV_ARGS(&host_direct_queue))));

    // Attach XUMA non-destructively to the host engine's device & queue
    ContextConfig cfg{};
    cfg.external_d3d12_device = host_device.Get();
    cfg.external_direct_queue = host_direct_queue.Get();
    cfg.request_vram_reservation = false;

    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize(cfg) == Status::Ok);
    XUMA_EXPECT(ctx.device_manager().native_d3d12_device() == host_device.Get());
    XUMA_EXPECT(ctx.sync_manager().native_queue(QueueType::Direct) == host_direct_queue.Get());

    BufferDesc bd{};
    bd.debug_name = "ExternalAttachedBuf";
    bd.size_bytes = 65536;
    ResourceHandle h = kInvalidResource;
    XUMA_EXPECT(ctx.resource_manager().create_buffer(bd, h) == Status::Ok);
    XUMA_EXPECT(ctx.resource_manager().native_resource(h) != nullptr);
    ctx.resource_manager().destroy(h);

    // Detach XUMA — host device & queue must remain completely valid and healthy!
    ctx.shutdown();
    XUMA_EXPECT(SUCCEEDED(host_device->GetDeviceRemovedReason()));
    ComPtr<ID3D12Fence> host_check_fence;
    XUMA_EXPECT(SUCCEEDED(host_device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&host_check_fence))));
    XUMA_EXPECT(SUCCEEDED(host_direct_queue->Signal(host_check_fence.Get(), 1)));
}

void test_texture2d_streaming_demote_promote() {
    using namespace xuma;
    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize() == Status::Ok);

    auto& rm = ctx.resource_manager();
    Texture2DDesc td{};
    td.debug_name = "StreamTex512_3Mips";
    td.width = 512;
    td.height = 512;
    td.mip_levels = 3; // 512x512, 256x256, 128x128
    td.dxgi_format = 28; // DXGI_FORMAT_R8G8B8A8_UNORM
    td.priority = ResourcePriority::Normal;
    td.preserve_on_evict = true;

    ResourceHandle tex = kInvalidResource;
    XUMA_EXPECT(rm.create_texture_2d(td, tex) == Status::Ok);
    XUMA_EXPECT(rm.residency_state(tex) == ResourceResidencyState::ResidentVram);

    std::vector<std::vector<std::uint8_t>> mips(3);
    for (std::uint32_t m = 0; m < 3; ++m) {
        const std::uint32_t w = 512u >> m;
        const std::uint32_t h = 512u >> m;
        const std::uint64_t pitch = static_cast<std::uint64_t>(w) * 4ULL;
        mips[m].resize(static_cast<std::size_t>(pitch * h));
        for (std::size_t i = 0; i < mips[m].size(); ++i) {
            mips[m][i] = static_cast<std::uint8_t>(((i * 19u) + (m * 73u) + 5u) & 0xFFu);
        }
        XUMA_EXPECT(rm.update_texture_2d(tex, m, mips[m].data(), pitch) == Status::Ok);
    }

    // Demote Texture2D (all 3 mips) from VRAM -> Cold System RAM
    XUMA_EXPECT(rm.demote_to_ram(tex) == Status::Ok);
    XUMA_EXPECT(rm.residency_state(tex) == ResourceResidencyState::EvictedToRam);
    XUMA_EXPECT(rm.native_resource(tex) == nullptr);

    // Promote Texture2D back to VRAM & verify every pixel of all 3 mips is 100% bit-exact
    XUMA_EXPECT(rm.ensure_resident(tex, 10) == Status::Ok);
    XUMA_EXPECT(rm.residency_state(tex) == ResourceResidencyState::ResidentVram);
    XUMA_EXPECT(rm.native_resource(tex) != nullptr);

    for (std::uint32_t m = 0; m < 3; ++m) {
        const std::uint32_t w = 512u >> m;
        const std::uint32_t h = 512u >> m;
        const std::uint64_t pitch = static_cast<std::uint64_t>(w) * 4ULL;
        std::vector<std::uint8_t> check(static_cast<std::size_t>(pitch * h), 0);
        XUMA_EXPECT(rm.readback_texture_2d(tex, m, check.data(), pitch) == Status::Ok);
        XUMA_EXPECT(std::memcmp(mips[m].data(), check.data(), mips[m].size()) == 0);
    }

    rm.destroy(tex);
    ctx.shutdown();
}

void test_async_prefetch_worker() {
    using namespace xuma;
    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize() == Status::Ok);

    auto& rm = ctx.resource_manager();
    constexpr std::size_t kCount = 4;
    constexpr std::uint64_t kSz = 1ULL * 1024ULL * 1024ULL;
    std::vector<ResourceHandle> hs(kCount, kInvalidResource);
    std::vector<std::uint8_t> buf(static_cast<std::size_t>(kSz));

    for (std::size_t i = 0; i < kCount; ++i) {
        BufferDesc bd{};
        bd.debug_name = "AsyncPrefetch_" + std::to_string(i);
        bd.size_bytes = kSz;
        bd.priority = (i % 2 == 0) ? ResourcePriority::High : ResourcePriority::Low;
        bd.preserve_on_evict = true;
        XUMA_EXPECT(rm.create_buffer(bd, hs[i]) == Status::Ok);
        std::memset(buf.data(), static_cast<int>(0x30 + i), buf.size());
        XUMA_EXPECT(rm.update_buffer_data(hs[i], buf.data(), kSz) == Status::Ok);
        XUMA_EXPECT(rm.demote_to_ram(hs[i]) == Status::Ok);
        XUMA_EXPECT(rm.residency_state(hs[i]) == ResourceResidencyState::EvictedToRam);
    }

    // Queue all 4 promotions asynchronously on the background worker thread
    for (std::size_t i = 0; i < kCount; ++i) {
        XUMA_EXPECT(rm.prefetch_async(hs[i], 20) == Status::Ok);
    }
    rm.wait_prefetch_idle();
    XUMA_EXPECT(rm.pending_prefetch_count() == 0);

    std::vector<std::uint8_t> verify(static_cast<std::size_t>(kSz), 0);
    for (std::size_t i = 0; i < kCount; ++i) {
        XUMA_EXPECT(rm.residency_state(hs[i]) == ResourceResidencyState::ResidentVram);
        XUMA_EXPECT(rm.readback_buffer_data(hs[i], verify.data(), kSz) == Status::Ok);
        XUMA_EXPECT(verify[0] == static_cast<std::uint8_t>(0x30 + i));
        XUMA_EXPECT(verify.back() == static_cast<std::uint8_t>(0x30 + i));
        rm.destroy(hs[i]);
    }
    ctx.shutdown();
}

void test_profiler_and_c_abi_v2() {
    XumaInitDesc desc{};
    desc.request_vram_reservation = 0;
    XumaContextHandle* ctx = nullptr;
    XUMA_EXPECT(xuma_create(&desc, &ctx) == 0);

    XumaTexture2DDescC td{};
    td.debug_name_utf8 = "CAbiTex256";
    td.width = 256;
    td.height = 256;
    td.mip_levels = 1;
    td.dxgi_format = 28;
    td.priority = 3;
    td.preserve_on_evict = 1;

    XumaResourceHandleC tex = 0;
    XUMA_EXPECT(xuma_create_texture_2d(ctx, &td, &tex) == 0);
    XUMA_EXPECT(xuma_get_native_d3d12_resource(ctx, tex) != nullptr);

    std::vector<std::uint8_t> pixels(256ULL * 256ULL * 4ULL, 0x7Cu);
    XUMA_EXPECT(xuma_update_texture_2d(ctx, tex, 0, pixels.data(), 256ULL * 4ULL) == 0);
    XUMA_EXPECT(xuma_demote_to_ram(ctx, tex) == 0);
    XUMA_EXPECT(xuma_get_native_d3d12_resource(ctx, tex) == nullptr);
    XUMA_EXPECT(xuma_prefetch_async(ctx, tex) == 0);
    xuma_wait_prefetch_idle(ctx);
    XUMA_EXPECT(xuma_get_native_d3d12_resource(ctx, tex) != nullptr);

    std::vector<std::uint8_t> out_px(256ULL * 256ULL * 4ULL, 0);
    XUMA_EXPECT(xuma_readback_texture_2d(ctx, tex, 0, out_px.data(), 256ULL * 4ULL) == 0);
    XUMA_EXPECT(std::memcmp(pixels.data(), out_px.data(), pixels.size()) == 0);

    for (int f = 0; f < 5; ++f) {
        XumaTelemetryC tele{};
        XumaResidencyReportC rep{};
        XUMA_EXPECT(xuma_begin_frame(ctx, &tele) == 0);
        XUMA_EXPECT(xuma_end_frame(ctx, 0, &rep) == 0);
    }

    const auto tmp = std::filesystem::temp_directory_path();
    const std::string p_json = (tmp / "xuma_test_trace.json").string();
    const std::string p_csv = (tmp / "xuma_test_trace.csv").string();
    const std::string p_chrome = (tmp / "xuma_test_chrome.json").string();

    XUMA_EXPECT(xuma_export_trace_json(ctx, p_json.c_str()) == 0);
    XUMA_EXPECT(xuma_export_trace_csv(ctx, p_csv.c_str()) == 0);
    XUMA_EXPECT(xuma_export_chrome_trace(ctx, p_chrome.c_str()) == 0);

    XUMA_EXPECT(std::filesystem::file_size(p_json) > 100);
    XUMA_EXPECT(std::filesystem::file_size(p_csv) > 100);
    XUMA_EXPECT(std::filesystem::file_size(p_chrome) > 100);

    std::error_code ec;
    std::filesystem::remove(p_json, ec);
    std::filesystem::remove(p_csv, ec);
    std::filesystem::remove(p_chrome, ec);

    xuma_destroy_resource(ctx, tex);
    xuma_destroy(ctx);
}

void test_avx2_simd_dirty_diff_and_gpu_upload() {
    using namespace xuma;
    constexpr std::size_t kLen = 1024 * 1024; // 1 MiB
    std::vector<std::uint8_t> a(kLen, 0x11u);
    std::vector<std::uint8_t> b = a;

    // Identical buffers -> 0 spans
    XUMA_EXPECT(compute_dirty_spans_simd(a.data(), b.data(), kLen, 0).empty());

    // Two nearby mutations (separated by 16 bytes) + one distant mutation
    b[512] ^= 0xFFu;
    b[532] ^= 0xFFu;
    b[65536] ^= 0xFFu;

    const auto exact = compute_dirty_spans_simd(a.data(), b.data(), kLen, 0);
    XUMA_EXPECT(exact.size() == 3);
    XUMA_EXPECT(exact[0].offset == 512 && exact[0].length == 4);
    XUMA_EXPECT(exact[1].offset == 532 && exact[1].length == 4);
    XUMA_EXPECT(exact[2].offset == 65536 && exact[2].length == 4);

    // With 32-byte gap coalescing, 512..516 and 532..536 merge into 512..536 (24 bytes)
    const auto merged = compute_dirty_spans_simd(a.data(), b.data(), kLen, 32);
    XUMA_EXPECT(merged.size() == 2);
    XUMA_EXPECT(merged[0].offset == 512 && merged[0].length == 24);
    XUMA_EXPECT(merged[1].offset == 65536 && merged[1].length == 4);

    // Live GPU roundtrip using TransferManager::upload_buffer_simd_diff
    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize() == Status::Ok);
    BufferDesc bd{};
    bd.debug_name = "SimdDiffGpuBuf";
    bd.size_bytes = kLen;
    ResourceHandle h = kInvalidResource;
    XUMA_EXPECT(ctx.resource_manager().create_buffer(bd, h) == Status::Ok);

    std::vector<std::uint8_t> shadow;
    DirtyUploadResult r1{}, r2{}, r3{};
    ID3D12Resource* res = ctx.resource_manager().native_resource(h);
    XUMA_EXPECT(ctx.transfer_manager().upload_buffer_simd_diff(res, 0, a.data(), kLen, shadow, r1, 32) == Status::Ok);
    XUMA_EXPECT(r1.bytes_uploaded == kLen);

    XUMA_EXPECT(ctx.transfer_manager().upload_buffer_simd_diff(res, 0, a.data(), kLen, shadow, r2, 32) == Status::Ok);
    XUMA_EXPECT(r2.bytes_uploaded == 0 && r2.bytes_skipped == kLen);

    XUMA_EXPECT(ctx.transfer_manager().upload_buffer_simd_diff(res, 0, b.data(), kLen, shadow, r3, 32) == Status::Ok);
    XUMA_EXPECT(r3.bytes_uploaded == 28 && r3.copy_regions == 2);
    XUMA_EXPECT(ctx.sync_manager().cpu_wait(r3.completion, 5000) == Status::Ok);

    std::vector<std::uint8_t> check(kLen, 0);
    XUMA_EXPECT(ctx.transfer_manager().readback_buffer(res, 0, check.data(), kLen) == Status::Ok);
    XUMA_EXPECT(std::memcmp(b.data(), check.data(), kLen) == 0);

    ctx.resource_manager().destroy(h);
    ctx.shutdown();
}

void test_commit_admission_schmitt_trigger() {
    using namespace xuma;
    constexpr std::uint64_t kMiB = 1024ULL * 1024ULL;
    constexpr std::uint64_t kGiB = 1024ULL * kMiB;

    CommitAdmissionState s{};
    // Healthy host (12 GiB phys, 16 GiB commit) -> not pressured
    s = XumaContext::evaluate_commit_admission(s, 12 * kGiB, 16 * kGiB, 100);
    XUMA_EXPECT(!s.host_pressured && !s.critical_commit && s.allow_speculative_upload && s.allow_staging_growth);

    // Drop commit to 3.5 GiB -> enters pressure
    s = XumaContext::evaluate_commit_admission(s, 10 * kGiB, 3584 * kMiB, 200);
    XUMA_EXPECT(s.host_pressured && !s.critical_commit);

    // Recover commit to 5.0 GiB (below 6 GiB exit threshold) -> STAYS pressured (Schmitt hysteresis!)
    s = XumaContext::evaluate_commit_admission(s, 10 * kGiB, 5 * kGiB, 300);
    XUMA_EXPECT(s.host_pressured);

    // Recover both >=5 GiB phys AND >=6 GiB commit -> exits pressure cleanly
    s = XumaContext::evaluate_commit_admission(s, 6 * kGiB, 7 * kGiB, 400);
    XUMA_EXPECT(!s.host_pressured);

    // Critical commit (< 1.5 GiB) -> staging growth blocked at 768 MiB, upload still open
    s = XumaContext::evaluate_commit_admission(s, 4 * kGiB, 768 * kMiB, 500);
    XUMA_EXPECT(s.critical_commit && s.allow_speculative_upload && !s.allow_staging_growth);

    // Backoff active -> blocks both speculative upload and staging growth
    s.backoff_until_ms = 1200;
    s = XumaContext::evaluate_commit_admission(s, 16 * kGiB, 16 * kGiB, 1000);
    XUMA_EXPECT(s.critical_commit && !s.allow_speculative_upload && !s.allow_staging_growth);
}

void test_selective_vram_tier_placement() {
    using namespace xuma;
    XumaContext ctx;
    XUMA_EXPECT(ctx.initialize() == Status::Ok);
    auto& rm = ctx.resource_manager();

    // Enforce a strict 2 MiB VRAM buffer tier cap to verify selective spillover into SystemCoherent
    rm.set_vram_buffer_tier_cap(2ULL * 1024ULL * 1024ULL);

    BufferDesc hot{};
    hot.debug_name = "HotBuf1M";
    hot.size_bytes = 1ULL * 1024ULL * 1024ULL;
    hot.priority = ResourcePriority::High;
    hot.auto_tier_select = true;

    BufferDesc overflow{};
    overflow.debug_name = "OverflowColdBuf2M";
    overflow.size_bytes = 2ULL * 1024ULL * 1024ULL;
    overflow.priority = ResourcePriority::Low;
    overflow.auto_tier_select = true;

    ResourceHandle h_hot = kInvalidResource, h_over = kInvalidResource;
    XUMA_EXPECT(rm.create_buffer(hot, h_hot) == Status::Ok);
    XUMA_EXPECT(rm.active_tier(h_hot) == MemoryTier::VramLocal);

    // 1 MiB + 2 MiB > 2 MiB cap -> Low priority overflow routes automatically to SystemCoherent (PCIe)!
    XUMA_EXPECT(rm.create_buffer(overflow, h_over) == Status::Ok);
    XUMA_EXPECT(rm.active_tier(h_over) == MemoryTier::SystemCoherent);

    rm.destroy(h_over);
    rm.destroy(h_hot);
    ctx.shutdown();
}

} // namespace

int main() {
    test_pressure_classification();
    test_hardware_policy_derivation();
    test_tlsf_allocator_stress();
    test_sync_and_memory_manager_live();
    test_transfer_dirty_diff_and_residency_roundtrip();
    test_c_abi_full_lifecycle();
    test_external_d3d12_attach_mode();
    test_texture2d_streaming_demote_promote();
    test_async_prefetch_worker();
    test_profiler_and_c_abi_v2();
    test_avx2_simd_dirty_diff_and_gpu_upload();
    test_commit_admission_schmitt_trigger();
    test_selective_vram_tier_placement();

    if (g_failures == 0) {
        std::cout << "[XUMA TESTS] ALL PASSED (13/13 test suites green)\n";
        return 0;
    }
    std::cerr << "[XUMA TESTS] FAILED (" << g_failures << " assertions failed)\n";
    return 1;
}
