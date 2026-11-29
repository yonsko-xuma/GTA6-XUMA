#pragma once

#include "xuma/xuma_memory_manager.hpp"
#include "xuma/xuma_sync_manager.hpp"
#include "xuma/xuma_transfer_manager.hpp"
#include "xuma/xuma_types.hpp"

#include <cstdint>
#include <memory>
#include <string>

struct ID3D12Device;
struct ID3D12Resource;

namespace xuma {

using ResourceHandle = std::uint64_t;
constexpr ResourceHandle kInvalidResource = 0;

enum class ResourceKind : std::uint8_t {
    Buffer = 0,
    Texture2D = 1,
    TiledStreamingBuffer = 2, ///< 64 KiB reserved/tiled resource with dynamic tile mappings
};

enum class ResourcePriority : std::uint8_t {
    Pinned = 0,    ///< Never demoted (RenderTargets, Depth, active UI)
    Critical = 1,  ///< Immediate camera-visible geometry / shaders
    High = 2,      ///< Near-field world textures & buffers
    Normal = 3,    ///< Mid-range assets
    Low = 4,       ///< Distant LODs / background assets
    Evictable = 5, ///< Cached / off-screen — first to demote to SystemBacking RAM
};

enum class ResourceResidencyState : std::uint8_t {
    ResidentVram = 0,  ///< Live in dedicated GPU VRAM
    EvictedToRam = 1,  ///< Demoted from VRAM; bytes preserved safely in cold SystemBacking RAM
    TiledPartial = 2,  ///< Reserved 64 KiB tiled resource (subset of tiles mapped into VRAM)
};

struct BufferDesc {
    std::string debug_name;
    std::uint64_t size_bytes = 0;
    ResourcePriority priority = ResourcePriority::Normal;
    MemoryTier preferred_tier = MemoryTier::VramLocal;
    bool preserve_on_evict = true; ///< Backup bytes to SystemBacking RAM when demoted out of VRAM
    bool auto_tier_select = false; ///< Allow Selective Tier Policy to route overflow cold buffers to SystemCoherent
};

struct Texture2DDesc {
    std::string debug_name;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
    std::uint16_t mip_levels = 1;
    std::uint32_t dxgi_format = 28; // DXGI_FORMAT_R8G8B8A8_UNORM
    ResourcePriority priority = ResourcePriority::Normal;
    bool preserve_on_evict = true;  ///< Backup texture subresources to Cold RAM when demoted out of VRAM
};

struct TiledBufferDesc {
    std::string debug_name;
    std::uint64_t virtual_size_bytes = 0; ///< Multiple of 64 KiB (e.g. 64 MiB virtual sparse buffer)
    ResourcePriority priority = ResourcePriority::Normal;
};

struct ResidencyPassReport {
    std::uint32_t demoted_resources = 0;
    std::uint64_t bytes_demoted_from_vram = 0;
    std::uint32_t trimmed_empty_pools = 0;
    std::uint64_t logical_total_bytes = 0;
    std::uint64_t resident_vram_bytes = 0;
    std::uint64_t cold_ram_backing_bytes = 0;
};

struct ResourceManagerStats {
    std::uint32_t total_resources = 0;
    std::uint32_t resident_vram_count = 0;
    std::uint32_t evicted_ram_count = 0;
    std::uint32_t tiled_resource_count = 0;
    std::uint64_t logical_bytes = 0;
    std::uint64_t resident_vram_bytes = 0;
    std::uint64_t cold_ram_bytes = 0;
    std::uint64_t tiled_virtual_bytes = 0;
    std::uint64_t tiled_mapped_vram_bytes = 0;
    std::uint64_t total_demotions = 0;
    std::uint64_t total_promotions = 0;
};

/// Unified Resource Manager + Priority Scheduler + Residency Controller.
/// Coordinates logical GPU resources across VRAM and Cold System RAM with automatic LRU demotion,
/// transparent on-demand promotion, dirty-chunk upload deduplication, and 64 KiB Tiled Streaming.
class ResourceManager {
public:
    ResourceManager();
    ~ResourceManager();

    ResourceManager(const ResourceManager&) = delete;
    ResourceManager& operator=(const ResourceManager&) = delete;

    Status initialize(
        ID3D12Device* device,
        const AdapterCapabilities& caps,
        SynchronizationManager* sync,
        MemoryManager* memory,
        TransferManager* transfer);

    void shutdown() noexcept;
    bool is_initialized() const noexcept;

    /// Create logical GPU resources
    Status create_buffer(const BufferDesc& desc, ResourceHandle& out_handle);
    Status create_texture_2d(const Texture2DDesc& desc, ResourceHandle& out_handle);
    Status create_tiled_buffer(const TiledBufferDesc& desc, ResourceHandle& out_handle);

    /// Destroy resource and defer VRAM release until GPU fences pass.
    void destroy(ResourceHandle handle);

    /// Update buffer data (uses 64-byte dirty-chunk deduplication on VRAM or writes cold RAM if evicted).
    Status update_buffer_data(
        ResourceHandle handle,
        const void* data,
        std::uint64_t byte_size,
        DirtyUploadResult* out_upload = nullptr);

    /// Read back buffer data transparently (from VRAM via Copy Queue or directly from Cold RAM if evicted).
    Status readback_buffer_data(ResourceHandle handle, void* out_data, std::uint64_t byte_size);

    /// Upload 2D texture subresource (mip) data (to VRAM via CopyTextureRegion or Cold RAM if evicted).
    Status update_texture_2d(
        ResourceHandle handle,
        std::uint32_t subresource_index,
        const void* src_pixels,
        std::uint64_t src_row_pitch,
        FencePoint* out_ready_fence = nullptr);

    /// Read back 2D texture subresource (mip) transparently from VRAM or Cold RAM.
    Status readback_texture_2d(
        ResourceHandle handle,
        std::uint32_t subresource_index,
        void* dst_pixels,
        std::uint64_t dst_row_pitch);

    /// Enqueue an asynchronous background promotion for an evicted resource (non-blocking for render thread).
    Status prefetch_async(ResourceHandle handle, std::uint64_t current_frame);

    /// Wait until all queued background prefetch promotions finish.
    void wait_prefetch_idle();

    /// Number of resources currently pending or in-flight in the async prefetch worker.
    std::uint32_t pending_prefetch_count() const noexcept;

    /// Update priority or mark resource as used on `current_frame`.
    Status set_priority(ResourceHandle handle, ResourcePriority priority);
    Status touch(ResourceHandle handle, std::uint64_t current_frame);

    /// Explicitly ensure a resource is resident in VRAM (promotes from Cold RAM if previously demoted).
    Status ensure_resident(ResourceHandle handle, std::uint64_t current_frame, FencePoint* out_ready_fence = nullptr);

    /// Explicitly demote a resource from VRAM to Cold SystemBacking RAM (preserving bytes if enabled).
    Status demote_to_ram(ResourceHandle handle);

    /// Map or unmap a range of 64 KiB tiles inside a TiledStreamingBuffer via D3D12 `UpdateTileMappings`.
    Status map_tiles(ResourceHandle handle, std::uint32_t start_tile, std::uint32_t tile_count);
    Status unmap_tiles(ResourceHandle handle, std::uint32_t start_tile, std::uint32_t tile_count);

    /// Run one Scheduler + Residency Controller pass.
    /// Enforces `soft_vram_limit_bytes` with dual hysteresis (`grace_frames` AND `grace_ms`),
    /// demoting lowest-priority LRU resources to Cold RAM while respecting `ram_backing_limit_bytes`,
    /// bounded incremental slice inspection (`max_inspect_per_pass`), and trimming empty pools.
    ResidencyPassReport run_residency_pass(
        std::uint64_t current_frame,
        std::uint64_t soft_vram_limit_bytes,
        std::uint64_t ram_backing_limit_bytes,
        std::uint32_t grace_frames,
        std::uint32_t grace_ms = 0,
        std::size_t max_inspect_per_pass = 8192);

    /// Configure the dedicated VRAM buffer tier cap for `BufferDesc::auto_tier_select`.
    void set_vram_buffer_tier_cap(std::uint64_t cap_bytes) noexcept;
    MemoryTier active_tier(ResourceHandle handle) const noexcept;

    ResourceResidencyState residency_state(ResourceHandle handle) const noexcept;
    ID3D12Resource* native_resource(ResourceHandle handle) const noexcept;
    ResourceManagerStats stats() const noexcept;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace xuma
