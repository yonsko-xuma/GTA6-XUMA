#pragma once

#include "xuma/xuma_sync_manager.hpp"
#include "xuma/xuma_types.hpp"

#include <cstdint>
#include <memory>
#include <vector>

struct ID3D12Device;
struct ID3D12Resource;

namespace xuma {

struct DirtyUploadResult {
    std::uint64_t bytes_uploaded = 0;
    std::uint64_t bytes_skipped = 0;
    std::uint32_t copy_regions = 0;
    FencePoint completion{};
};

struct TransferStats {
    std::uint64_t total_bytes_uploaded = 0;
    std::uint64_t total_bytes_skipped_by_diff = 0;
    std::uint64_t total_bytes_readback = 0;
    std::uint64_t total_copy_submissions = 0;
    std::uint64_t frame_bytes_uploaded = 0;
    std::uint64_t frame_budget_bytes = 0;
    std::uint64_t staging_ring_capacity_bytes = 0;
};

struct ByteSpan {
    std::uint64_t offset = 0;
    std::uint64_t length = 0;
};

/// Fast SIMD (AVX2 256B/iter with automatic scalar fallback) 32-bit word diff between `prev_data`
/// and `curr_data`, coalescing adjacent dirty spans separated by at most `gap_coalesce_bytes`.
std::vector<ByteSpan> compute_dirty_spans_simd(
    const void* prev_data,
    const void* curr_data,
    std::uint64_t byte_size,
    std::uint64_t gap_coalesce_bytes = 0);

/// Returns true if the host CPU supports AVX2 SIMD instructions.
bool cpu_supports_avx2() noexcept;

/// Asynchronous PCIe-aware RAM <-> VRAM Transfer Manager.
/// Uses a dedicated D3D12 Copy Queue, ring-buffered upload staging heap, 16-slot command allocator
/// ring, 64-byte FNV-1a dirty-chunk deduplication, and per-frame PCIe bandwidth throttling.
class TransferManager {
public:
    TransferManager();
    ~TransferManager();

    TransferManager(const TransferManager&) = delete;
    TransferManager& operator=(const TransferManager&) = delete;

    Status initialize(
        ID3D12Device* device,
        SynchronizationManager* sync,
        std::uint64_t staging_ring_bytes = 32ULL * 1024ULL * 1024ULL,
        std::uint64_t readback_bytes = 16ULL * 1024ULL * 1024ULL);

    void shutdown() noexcept;
    bool is_initialized() const noexcept;

    /// Reset the per-frame PCIe migration budget counter at the start of each frame.
    void begin_frame(std::uint64_t pcie_budget_per_frame_bytes) noexcept;

    /// Remaining PCIe transfer budget in the current frame.
    std::uint64_t remaining_frame_budget() const noexcept;

    /// Upload a full buffer range from CPU memory to a VRAM `ID3D12Resource` asynchronously on the Copy Queue.
    /// Automatically chunks uploads exceeding staging ring capacity (anti-TDR).
    Status upload_buffer(
        ID3D12Resource* dst_resource,
        std::uint64_t dst_offset,
        const void* src_data,
        std::uint64_t byte_size,
        FencePoint& out_completion,
        bool enforce_frame_budget = false);

    /// Dirty-aware upload using 64-byte FNV-1a chunk hashing: compares `src_data` against
    /// `inout_chunk_hashes`, coalesces only changed spans into minimal CopyBufferRegion calls,
    /// and skips unchanged bytes completely (zero PCIe traffic for identical data).
    Status upload_buffer_dirty_aware(
        ID3D12Resource* dst_resource,
        std::uint64_t dst_offset,
        const void* src_data,
        std::uint64_t byte_size,
        std::vector<std::uint64_t>& inout_chunk_hashes,
        DirtyUploadResult& out_result,
        bool enforce_frame_budget = false);

    /// Ultra-fast AVX2 SIMD 256-byte/iter shadow-compared upload: compares `src_data` directly
    /// against `inout_shadow` (updating `inout_shadow` in place), coalesces gaps <= `gap_coalesce_bytes`,
    /// and transfers strictly the changed dword spans over the Copy Queue.
    Status upload_buffer_simd_diff(
        ID3D12Resource* dst_resource,
        std::uint64_t dst_offset,
        const void* src_data,
        std::uint64_t byte_size,
        std::vector<std::uint8_t>& inout_shadow,
        DirtyUploadResult& out_result,
        std::uint64_t gap_coalesce_bytes = 64,
        bool enforce_frame_budget = false);

    /// Copy from a GPU VRAM `ID3D12Resource` back to CPU memory (used for cold-RAM demotion backup & validation).
    Status readback_buffer(
        ID3D12Resource* src_resource,
        std::uint64_t src_offset,
        void* dst_data,
        std::uint64_t byte_size);

    /// Upload a 2D texture subresource (mip) via Copy Queue using D3D12 CopyTextureRegion
    /// with automatic 256-byte row-pitch & 512-byte placement alignment.
    Status upload_texture_2d(
        ID3D12Resource* dst_texture,
        std::uint32_t subresource_index,
        const void* src_pixels,
        std::uint64_t src_row_pitch,
        FencePoint& out_completion,
        bool enforce_frame_budget = false);

    /// Read back a 2D texture subresource (mip) from VRAM to CPU memory (for lossless demotion & validation).
    Status readback_texture_2d(
        ID3D12Resource* src_texture,
        std::uint32_t subresource_index,
        void* dst_pixels,
        std::uint64_t dst_row_pitch);

    TransferStats stats() const noexcept;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace xuma
