#include "xuma/xuma_resource_manager.hpp"

#include <windows.h>
#include <d3d12.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <queue>
#include <thread>
#include <unordered_map>
#include <vector>

namespace xuma {

namespace {

using Microsoft::WRL::ComPtr;

constexpr std::uint64_t kTileSize = 65536ULL; // 64 KiB D3D12 standard tile
constexpr std::uint64_t kTileHeapTiles = 1024; // 64 MiB per VRAM tile heap

ResidencyClass to_residency_class(ResourcePriority p) noexcept {
    switch (p) {
        case ResourcePriority::Pinned:
        case ResourcePriority::Critical:
            return ResidencyClass::Pinned;
        case ResourcePriority::High:
            return ResidencyClass::High;
        case ResourcePriority::Normal:
            return ResidencyClass::Normal;
        case ResourcePriority::Low:
        case ResourcePriority::Evictable:
            return ResidencyClass::Low;
    }
    return ResidencyClass::Normal;
}

D3D12_RESOURCE_DESC make_buffer_desc(std::uint64_t size_bytes) noexcept {
    D3D12_RESOURCE_DESC rd{};
    rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    rd.Alignment = 0;
    rd.Width = size_bytes;
    rd.Height = 1;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = 1;
    rd.Format = DXGI_FORMAT_UNKNOWN;
    rd.SampleDesc.Count = 1;
    rd.SampleDesc.Quality = 0;
    rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    rd.Flags = D3D12_RESOURCE_FLAG_NONE;
    return rd;
}

D3D12_RESOURCE_DESC make_texture2d_desc(const Texture2DDesc& td) noexcept {
    D3D12_RESOURCE_DESC rd{};
    rd.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    rd.Alignment = 0;
    rd.Width = td.width;
    rd.Height = td.height;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = td.mip_levels;
    rd.Format = static_cast<DXGI_FORMAT>(td.dxgi_format);
    rd.SampleDesc.Count = 1;
    rd.SampleDesc.Quality = 0;
    rd.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    rd.Flags = D3D12_RESOURCE_FLAG_NONE;
    return rd;
}

} // namespace

struct ResourceManager::Impl {
    struct TilePool {
        ComPtr<ID3D12Heap> heap;
        std::vector<std::uint32_t> free_tiles;
    };

    struct PrefetchJob {
        ResourceHandle handle = kInvalidResource;
        std::uint64_t frame = 0;
        ResourcePriority priority = ResourcePriority::Normal;
        std::uint64_t seq = 0;
    };

    struct PrefetchOrder {
        bool operator()(const PrefetchJob& a, const PrefetchJob& b) const noexcept {
            if (a.priority != b.priority) {
                return static_cast<std::uint8_t>(a.priority) > static_cast<std::uint8_t>(b.priority);
            }
            return a.seq > b.seq;
        }
    };

    struct Entry {
        ResourceHandle handle = kInvalidResource;
        std::string debug_name;
        ResourceKind kind = ResourceKind::Buffer;
        ResourcePriority priority = ResourcePriority::Normal;
        MemoryTier preferred_tier = MemoryTier::VramLocal;
        ResourceResidencyState state = ResourceResidencyState::ResidentVram;
        bool preserve_on_evict = true;

        std::uint64_t logical_size = 0;
        std::uint64_t alignment = 65536;
        std::uint64_t last_used_frame = 0;
        std::chrono::steady_clock::time_point last_used_time = std::chrono::steady_clock::now();
        std::uint64_t access_count = 0;

        // VRAM residency objects
        MemoryBlock vram_block{};
        ComPtr<ID3D12Resource> d3d_resource;

        // Cold System RAM backing (allocated only when demoted)
        MemoryBlock ram_block{};
        bool has_ram_backup = false;

        // Dirty-chunk hashes for zero-redundant PCIe uploads (buffers)
        std::vector<std::uint64_t> dirty_hashes;

        // Texture2D metadata & subresource copy layouts (for lossless demote/promote)
        Texture2DDesc tex_desc{};
        std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> tex_footprints;
        std::vector<UINT> tex_num_rows;
        std::vector<UINT64> tex_row_sizes;
        std::uint64_t tex_total_copy_bytes = 0;

        // Tiled resource state (maps tile_index -> (pool_idx, tile_offset_in_pool))
        std::uint32_t total_tiles = 0;
        std::unordered_map<std::uint32_t, std::pair<std::uint32_t, std::uint32_t>> mapped_tiles;
    };

    ID3D12Device* device = nullptr;
    AdapterCapabilities caps{};
    SynchronizationManager* sync = nullptr;
    MemoryManager* memory = nullptr;
    TransferManager* transfer = nullptr;

    mutable std::mutex mutex;
    std::unordered_map<ResourceHandle, std::unique_ptr<Entry>> entries;
    std::vector<std::unique_ptr<TilePool>> tile_pools;
    ResourceHandle next_handle = 1;
    std::uint64_t vram_buffer_tier_cap_bytes = 0;
    std::size_t sweep_cursor = 0;
    std::uint64_t total_demotions = 0;
    std::uint64_t total_promotions = 0;
    bool initialized = false;

    // Async background prefetch streaming worker
    mutable std::mutex prefetch_mutex;
    std::condition_variable prefetch_cv;
    std::condition_variable prefetch_idle_cv;
    std::priority_queue<PrefetchJob, std::vector<PrefetchJob>, PrefetchOrder> prefetch_queue;
    std::thread prefetch_thread;
    std::uint64_t prefetch_seq = 0;
    std::uint32_t prefetch_inflight = 0;
    bool prefetch_stop = false;

    Status allocate_tile(std::uint32_t& out_pool_idx, std::uint32_t& out_tile_offset) {
        for (std::uint32_t i = 0; i < static_cast<std::uint32_t>(tile_pools.size()); ++i) {
            if (!tile_pools[i]->free_tiles.empty()) {
                out_pool_idx = i;
                out_tile_offset = tile_pools[i]->free_tiles.back();
                tile_pools[i]->free_tiles.pop_back();
                return Status::Ok;
            }
        }
        auto tp = std::make_unique<TilePool>();
        D3D12_HEAP_DESC hd{};
        hd.SizeInBytes = kTileHeapTiles * kTileSize;
        hd.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
        hd.Alignment = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
        hd.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
        if (FAILED(device->CreateHeap(&hd, IID_PPV_ARGS(&tp->heap)))) {
            return Status::OutOfMemory;
        }
        tp->free_tiles.reserve(kTileHeapTiles);
        for (std::uint32_t t = static_cast<std::uint32_t>(kTileHeapTiles); t > 0; --t) {
            tp->free_tiles.push_back(t - 1);
        }
        out_pool_idx = static_cast<std::uint32_t>(tile_pools.size());
        out_tile_offset = tp->free_tiles.back();
        tp->free_tiles.pop_back();
        tile_pools.push_back(std::move(tp));
        return Status::Ok;
    }

    Status create_placed_buffer(Entry& e) {
        const D3D12_RESOURCE_DESC rd = make_buffer_desc(e.logical_size);
        const D3D12_RESOURCE_ALLOCATION_INFO ai = device->GetResourceAllocationInfo(0, 1, &rd);
        const std::uint64_t alloc_size = std::max(ai.SizeInBytes, e.logical_size);
        const std::uint64_t alloc_align = std::max<std::uint64_t>(ai.Alignment, 65536ULL);
        e.alignment = alloc_align;

        MemoryBlock blk{};
        const Status ast = memory->allocate(
            e.preferred_tier,
            to_residency_class(e.priority),
            alloc_size,
            alloc_align,
            blk);
        if (ast != Status::Ok) {
            return ast;
        }

        const D3D12_RESOURCE_STATES init_state =
            (blk.tier == MemoryTier::VramLocal) ? D3D12_RESOURCE_STATE_COMMON : D3D12_RESOURCE_STATE_GENERIC_READ;

        ComPtr<ID3D12Resource> res;
        if (FAILED(device->CreatePlacedResource(
                blk.native_heap,
                blk.heap_offset,
                &rd,
                init_state,
                nullptr,
                IID_PPV_ARGS(&res)))) {
            memory->free_immediate(blk);
            return Status::OutOfMemory;
        }

        e.vram_block = blk;
        e.d3d_resource = std::move(res);
        e.state = ResourceResidencyState::ResidentVram;
        return Status::Ok;
    }

    Status create_placed_texture2d(Entry& e) {
        const D3D12_RESOURCE_DESC rd = make_texture2d_desc(e.tex_desc);
        const D3D12_RESOURCE_ALLOCATION_INFO ai = device->GetResourceAllocationInfo(0, 1, &rd);
        if (ai.SizeInBytes == UINT64_MAX || ai.SizeInBytes == 0) {
            return Status::InvalidArgument;
        }

        const std::uint64_t alloc_align = std::max<std::uint64_t>(ai.Alignment, 65536ULL);
        MemoryBlock blk{};
        const Status ast = memory->allocate(
            MemoryTier::VramLocal,
            to_residency_class(e.priority),
            ai.SizeInBytes,
            alloc_align,
            blk);
        if (ast != Status::Ok) {
            return ast;
        }

        ComPtr<ID3D12Resource> res;
        if (FAILED(device->CreatePlacedResource(
                blk.native_heap,
                blk.heap_offset,
                &rd,
                D3D12_RESOURCE_STATE_COMMON,
                nullptr,
                IID_PPV_ARGS(&res)))) {
            memory->free_immediate(blk);
            return Status::OutOfMemory;
        }

        const UINT mips = std::max<UINT>(1u, static_cast<UINT>(e.tex_desc.mip_levels));
        e.tex_footprints.resize(mips);
        e.tex_num_rows.resize(mips);
        e.tex_row_sizes.resize(mips);
        UINT64 total_copy_bytes = 0;
        device->GetCopyableFootprints(
            &rd,
            0,
            mips,
            0,
            e.tex_footprints.data(),
            e.tex_num_rows.data(),
            e.tex_row_sizes.data(),
            &total_copy_bytes);
        e.tex_total_copy_bytes = total_copy_bytes;
        e.logical_size = ai.SizeInBytes;
        e.alignment = alloc_align;
        e.vram_block = blk;
        e.d3d_resource = std::move(res);
        e.state = ResourceResidencyState::ResidentVram;
        return Status::Ok;
    }
};

ResourceManager::ResourceManager() : impl_(std::make_unique<Impl>()) {}

ResourceManager::~ResourceManager() {
    shutdown();
}

Status ResourceManager::initialize(
    ID3D12Device* device,
    const AdapterCapabilities& caps,
    SynchronizationManager* sync,
    MemoryManager* memory,
    TransferManager* transfer) {
    shutdown();
    if (!device || !sync || !memory || !transfer) {
        return Status::InvalidArgument;
    }
    impl_->device = device;
    impl_->caps = caps;
    impl_->sync = sync;
    impl_->memory = memory;
    impl_->transfer = transfer;
    impl_->prefetch_stop = false;
    impl_->prefetch_inflight = 0;
    impl_->initialized = true;

    impl_->prefetch_thread = std::thread([this]() {
        for (;;) {
            Impl::PrefetchJob job{};
            {
                std::unique_lock lock(impl_->prefetch_mutex);
                impl_->prefetch_cv.wait(lock, [this]() {
                    return impl_->prefetch_stop || !impl_->prefetch_queue.empty();
                });
                if (impl_->prefetch_stop && impl_->prefetch_queue.empty()) {
                    break;
                }
                if (impl_->prefetch_stop) {
                    break;
                }
                job = impl_->prefetch_queue.top();
                impl_->prefetch_queue.pop();
                impl_->prefetch_inflight += 1;
            }

            // Promote strictly outside prefetch_mutex to prevent lock-order inversion
            (void)ensure_resident(job.handle, job.frame, nullptr);

            {
                std::lock_guard lock(impl_->prefetch_mutex);
                if (impl_->prefetch_inflight > 0) {
                    impl_->prefetch_inflight -= 1;
                }
                if (impl_->prefetch_queue.empty() && impl_->prefetch_inflight == 0) {
                    impl_->prefetch_idle_cv.notify_all();
                }
            }
        }
    });

    return Status::Ok;
}

void ResourceManager::shutdown() noexcept {
    if (!impl_) return;

    // 1. Stop and join background prefetch worker FIRST while D3D12 resources are still valid
    {
        std::lock_guard lock(impl_->prefetch_mutex);
        impl_->prefetch_stop = true;
        while (!impl_->prefetch_queue.empty()) {
            impl_->prefetch_queue.pop();
        }
    }
    impl_->prefetch_cv.notify_all();
    impl_->prefetch_idle_cv.notify_all();
    if (impl_->prefetch_thread.joinable()) {
        impl_->prefetch_thread.join();
    }

    if (impl_->initialized && impl_->sync && impl_->sync->is_initialized()) {
        (void)impl_->sync->wait_idle(3000);
    }

    std::unordered_map<ResourceHandle, std::unique_ptr<Impl::Entry>> to_drop;
    std::vector<std::unique_ptr<Impl::TilePool>> pools_drop;
    {
        std::lock_guard lock(impl_->mutex);
        to_drop.swap(impl_->entries);
        pools_drop.swap(impl_->tile_pools);
        impl_->initialized = false;
    }

    for (auto& [h, e] : to_drop) {
        if (!e) continue;
        e->d3d_resource.Reset();
        if (e->vram_block.valid() && impl_->memory && impl_->memory->is_initialized()) {
            impl_->memory->free_immediate(e->vram_block);
        }
        if (e->ram_block.valid() && impl_->memory && impl_->memory->is_initialized()) {
            impl_->memory->free_immediate(e->ram_block);
        }
    }
    pools_drop.clear();

    impl_->device = nullptr;
    impl_->sync = nullptr;
    impl_->memory = nullptr;
    impl_->transfer = nullptr;
}

bool ResourceManager::is_initialized() const noexcept {
    return impl_ && impl_->initialized;
}

Status ResourceManager::create_buffer(const BufferDesc& desc, ResourceHandle& out_handle) {
    out_handle = kInvalidResource;
    if (!is_initialized()) return Status::NotInitialized;
    if (desc.size_bytes == 0) return Status::InvalidArgument;

    auto entry = std::make_unique<Impl::Entry>();
    entry->debug_name = desc.debug_name;
    entry->kind = ResourceKind::Buffer;
    entry->priority = desc.priority;
    entry->preferred_tier = desc.preferred_tier;
    entry->preserve_on_evict = desc.preserve_on_evict;
    entry->logical_size = desc.size_bytes;

    // Selective VRAM Tier Placement: protect RenderTarget/Texture headroom on 8 GB GPUs by routing
    // low-priority overflow buffers to GPU-accessible SystemCoherent when VRAM buffer cap is reached.
    if (desc.auto_tier_select &&
        entry->preferred_tier == MemoryTier::VramLocal &&
        entry->priority >= ResourcePriority::Normal) {
        std::lock_guard lock(impl_->mutex);
        if (impl_->vram_buffer_tier_cap_bytes > 0) {
            std::uint64_t live_vram_buffers = 0;
            for (const auto& [h, existing] : impl_->entries) {
                (void)h;
                if (existing && existing->kind == ResourceKind::Buffer &&
                    existing->state == ResourceResidencyState::ResidentVram &&
                    existing->vram_block.tier == MemoryTier::VramLocal) {
                    live_vram_buffers += existing->logical_size;
                }
            }
            if (live_vram_buffers + desc.size_bytes > impl_->vram_buffer_tier_cap_bytes) {
                entry->preferred_tier = MemoryTier::SystemCoherent;
            }
        }
    }

    const Status cst = impl_->create_placed_buffer(*entry);
    if (cst != Status::Ok) {
        return cst;
    }

    std::lock_guard lock(impl_->mutex);
    const ResourceHandle handle = impl_->next_handle++;
    entry->handle = handle;
    impl_->entries.emplace(handle, std::move(entry));
    out_handle = handle;
    return Status::Ok;
}

Status ResourceManager::create_texture_2d(const Texture2DDesc& desc, ResourceHandle& out_handle) {
    out_handle = kInvalidResource;
    if (!is_initialized()) return Status::NotInitialized;
    if (desc.width == 0 || desc.height == 0) return Status::InvalidArgument;

    auto entry = std::make_unique<Impl::Entry>();
    entry->debug_name = desc.debug_name;
    entry->kind = ResourceKind::Texture2D;
    entry->priority = desc.priority;
    entry->preferred_tier = MemoryTier::VramLocal;
    entry->preserve_on_evict = desc.preserve_on_evict;
    entry->tex_desc = desc;
    if (entry->tex_desc.mip_levels == 0) {
        entry->tex_desc.mip_levels = 1;
    }

    const Status cst = impl_->create_placed_texture2d(*entry);
    if (cst != Status::Ok) {
        return cst;
    }

    std::lock_guard lock(impl_->mutex);
    const ResourceHandle handle = impl_->next_handle++;
    entry->handle = handle;
    impl_->entries.emplace(handle, std::move(entry));
    out_handle = handle;
    return Status::Ok;
}

Status ResourceManager::create_tiled_buffer(const TiledBufferDesc& desc, ResourceHandle& out_handle) {
    out_handle = kInvalidResource;
    if (!is_initialized()) return Status::NotInitialized;
    if (desc.virtual_size_bytes == 0 || (desc.virtual_size_bytes % kTileSize) != 0) {
        return Status::InvalidArgument;
    }
    if (impl_->caps.tiled_resources_tier < 1) {
        return Status::UnsupportedFeature;
    }

    const D3D12_RESOURCE_DESC rd = make_buffer_desc(desc.virtual_size_bytes);
    ComPtr<ID3D12Resource> res;
    if (FAILED(impl_->device->CreateReservedResource(
            &rd,
            D3D12_RESOURCE_STATE_COMMON,
            nullptr,
            IID_PPV_ARGS(&res)))) {
        return Status::OutOfMemory;
    }

    auto entry = std::make_unique<Impl::Entry>();
    entry->debug_name = desc.debug_name;
    entry->kind = ResourceKind::TiledStreamingBuffer;
    entry->priority = desc.priority;
    entry->preferred_tier = MemoryTier::VramLocal;
    entry->state = ResourceResidencyState::TiledPartial;
    entry->preserve_on_evict = false;
    entry->logical_size = desc.virtual_size_bytes;
    entry->total_tiles = static_cast<std::uint32_t>(desc.virtual_size_bytes / kTileSize);
    entry->d3d_resource = std::move(res);

    std::lock_guard lock(impl_->mutex);
    const ResourceHandle handle = impl_->next_handle++;
    entry->handle = handle;
    impl_->entries.emplace(handle, std::move(entry));
    out_handle = handle;
    return Status::Ok;
}

void ResourceManager::destroy(ResourceHandle handle) {
    if (!is_initialized() || handle == kInvalidResource) return;

    std::unique_ptr<Impl::Entry> entry;
    {
        std::lock_guard lock(impl_->mutex);
        auto it = impl_->entries.find(handle);
        if (it == impl_->entries.end()) return;
        entry = std::move(it->second);
        impl_->entries.erase(it);

        // Return tiled pool slots safely after GPU finishes
        if (entry->kind == ResourceKind::TiledStreamingBuffer && !entry->mapped_tiles.empty()) {
            auto returned = std::move(entry->mapped_tiles);
            impl_->sync->defer_until_all_queues([this, returned = std::move(returned)]() {
                std::lock_guard l(impl_->mutex);
                for (const auto& [tile_idx, pool_slot] : returned) {
                    (void)tile_idx;
                    if (pool_slot.first < impl_->tile_pools.size()) {
                        impl_->tile_pools[pool_slot.first]->free_tiles.push_back(pool_slot.second);
                    }
                }
            });
        }
    }

    if (entry->ram_block.valid()) {
        impl_->memory->free_immediate(entry->ram_block);
    }

    if (entry->d3d_resource || entry->vram_block.valid()) {
        ComPtr<ID3D12Resource> res = std::move(entry->d3d_resource);
        MemoryBlock vblk = entry->vram_block;
        MemoryManager* mem = impl_->memory;
        impl_->sync->defer_until_all_queues([res = std::move(res), vblk, mem]() mutable {
            res.Reset();
            if (vblk.valid() && mem && mem->is_initialized()) {
                mem->free_immediate(vblk);
            }
        });
    }
}

Status ResourceManager::update_buffer_data(
    ResourceHandle handle,
    const void* data,
    std::uint64_t byte_size,
    DirtyUploadResult* out_upload) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!data || byte_size == 0) return Status::InvalidArgument;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    if (e.kind != ResourceKind::Buffer || byte_size > e.logical_size) {
        return Status::InvalidArgument;
    }

    if (e.state == ResourceResidencyState::EvictedToRam) {
        if (!e.ram_block.valid() || !e.ram_block.cpu_ptr) {
            return Status::InternalError;
        }
        std::memcpy(e.ram_block.cpu_ptr, data, static_cast<std::size_t>(byte_size));
        e.has_ram_backup = true;
        e.dirty_hashes.clear();
        if (out_upload) {
            *out_upload = {};
            out_upload->bytes_skipped = byte_size; // Kept in RAM until promoted
        }
        return Status::Ok;
    }

    DirtyUploadResult res{};
    const Status ust = impl_->transfer->upload_buffer_dirty_aware(
        e.d3d_resource.Get(),
        0,
        data,
        byte_size,
        e.dirty_hashes,
        res,
        false);
    if (ust != Status::Ok) {
        return ust;
    }

    // Ensure Direct queue waits on Copy queue before shaders read updated buffer
    if (res.completion.value != 0) {
        (void)impl_->sync->gpu_wait(QueueType::Direct, res.completion);
    }
    if (out_upload) {
        *out_upload = res;
    }
    return Status::Ok;
}

Status ResourceManager::readback_buffer_data(ResourceHandle handle, void* out_data, std::uint64_t byte_size) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!out_data || byte_size == 0) return Status::InvalidArgument;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    if (byte_size > e.logical_size) return Status::InvalidArgument;

    if (e.state == ResourceResidencyState::EvictedToRam) {
        if (!e.ram_block.valid() || !e.ram_block.cpu_ptr) return Status::InternalError;
        std::memcpy(out_data, e.ram_block.cpu_ptr, static_cast<std::size_t>(byte_size));
        return Status::Ok;
    }

    if (!e.d3d_resource) return Status::InternalError;
    return impl_->transfer->readback_buffer(e.d3d_resource.Get(), 0, out_data, byte_size);
}

Status ResourceManager::update_texture_2d(
    ResourceHandle handle,
    std::uint32_t subresource_index,
    const void* src_pixels,
    std::uint64_t src_row_pitch,
    FencePoint* out_ready_fence) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!src_pixels || src_row_pitch == 0) return Status::InvalidArgument;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    if (e.kind != ResourceKind::Texture2D || subresource_index >= e.tex_footprints.size()) {
        return Status::InvalidArgument;
    }

    if (e.state == ResourceResidencyState::EvictedToRam) {
        if (!e.ram_block.valid() || !e.ram_block.cpu_ptr) {
            return Status::InternalError;
        }
        const auto& fp = e.tex_footprints[subresource_index];
        const UINT num_rows = e.tex_num_rows[subresource_index];
        const UINT64 row_sz = e.tex_row_sizes[subresource_index];
        const auto* src_bytes = static_cast<const std::uint8_t*>(src_pixels);
        auto* dst_base = static_cast<std::uint8_t*>(e.ram_block.cpu_ptr) + fp.Offset;
        const std::size_t copy_row = static_cast<std::size_t>(std::min<std::uint64_t>(row_sz, src_row_pitch));
        for (UINT row = 0; row < num_rows; ++row) {
            std::memcpy(
                dst_base + static_cast<std::uint64_t>(row) * fp.Footprint.RowPitch,
                src_bytes + static_cast<std::uint64_t>(row) * src_row_pitch,
                copy_row);
        }
        e.has_ram_backup = true;
        if (out_ready_fence) *out_ready_fence = {};
        return Status::Ok;
    }

    FencePoint ready{};
    const Status ust = impl_->transfer->upload_texture_2d(
        e.d3d_resource.Get(),
        subresource_index,
        src_pixels,
        src_row_pitch,
        ready,
        false);
    if (ust != Status::Ok) return ust;

    if (ready.value != 0) {
        (void)impl_->sync->gpu_wait(QueueType::Direct, ready);
    }
    if (out_ready_fence) *out_ready_fence = ready;
    return Status::Ok;
}

Status ResourceManager::readback_texture_2d(
    ResourceHandle handle,
    std::uint32_t subresource_index,
    void* dst_pixels,
    std::uint64_t dst_row_pitch) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!dst_pixels || dst_row_pitch == 0) return Status::InvalidArgument;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    if (e.kind != ResourceKind::Texture2D || subresource_index >= e.tex_footprints.size()) {
        return Status::InvalidArgument;
    }

    if (e.state == ResourceResidencyState::EvictedToRam) {
        if (!e.ram_block.valid() || !e.ram_block.cpu_ptr) return Status::InternalError;
        const auto& fp = e.tex_footprints[subresource_index];
        const UINT num_rows = e.tex_num_rows[subresource_index];
        const UINT64 row_sz = e.tex_row_sizes[subresource_index];
        const auto* src_base = static_cast<const std::uint8_t*>(e.ram_block.cpu_ptr) + fp.Offset;
        auto* dst_bytes = static_cast<std::uint8_t*>(dst_pixels);
        const std::size_t copy_row = static_cast<std::size_t>(std::min<std::uint64_t>(row_sz, dst_row_pitch));
        for (UINT row = 0; row < num_rows; ++row) {
            std::memcpy(
                dst_bytes + static_cast<std::uint64_t>(row) * dst_row_pitch,
                src_base + static_cast<std::uint64_t>(row) * fp.Footprint.RowPitch,
                copy_row);
        }
        return Status::Ok;
    }

    if (!e.d3d_resource) return Status::InternalError;
    return impl_->transfer->readback_texture_2d(e.d3d_resource.Get(), subresource_index, dst_pixels, dst_row_pitch);
}

Status ResourceManager::prefetch_async(ResourceHandle handle, std::uint64_t current_frame) {
    if (!is_initialized()) return Status::NotInitialized;

    ResourcePriority prio = ResourcePriority::Normal;
    {
        std::lock_guard lock(impl_->mutex);
        auto it = impl_->entries.find(handle);
        if (it == impl_->entries.end() || !it->second) return Status::InvalidArgument;
        Impl::Entry& e = *it->second;
        e.last_used_frame = current_frame;
        if (e.state != ResourceResidencyState::EvictedToRam) {
            return Status::Ok; // Already resident in VRAM
        }
        prio = e.priority;
    }

    {
        std::lock_guard plock(impl_->prefetch_mutex);
        impl_->prefetch_queue.push(Impl::PrefetchJob{handle, current_frame, prio, impl_->prefetch_seq++});
    }
    impl_->prefetch_cv.notify_one();
    return Status::Ok;
}

void ResourceManager::wait_prefetch_idle() {
    if (!impl_) return;
    std::unique_lock lock(impl_->prefetch_mutex);
    impl_->prefetch_idle_cv.wait(lock, [this]() {
        return impl_->prefetch_stop || (impl_->prefetch_queue.empty() && impl_->prefetch_inflight == 0);
    });
}

std::uint32_t ResourceManager::pending_prefetch_count() const noexcept {
    if (!impl_) return 0;
    std::lock_guard lock(impl_->prefetch_mutex);
    return static_cast<std::uint32_t>(impl_->prefetch_queue.size()) + impl_->prefetch_inflight;
}

Status ResourceManager::set_priority(ResourceHandle handle, ResourcePriority priority) {
    if (!is_initialized()) return Status::NotInitialized;
    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    it->second->priority = priority;
    return Status::Ok;
}

Status ResourceManager::touch(ResourceHandle handle, std::uint64_t current_frame) {
    if (!is_initialized()) return Status::NotInitialized;
    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    it->second->last_used_frame = current_frame;
    it->second->last_used_time = std::chrono::steady_clock::now();
    it->second->access_count += 1;
    return Status::Ok;
}

Status ResourceManager::demote_to_ram(ResourceHandle handle) {
    if (!is_initialized()) return Status::NotInitialized;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;

    if (e.kind != ResourceKind::Buffer && e.kind != ResourceKind::Texture2D) return Status::UnsupportedFeature;
    if (e.priority == ResourcePriority::Pinned || e.priority == ResourcePriority::Critical) {
        return Status::InvalidArgument;
    }
    if (e.state == ResourceResidencyState::EvictedToRam) {
        return Status::Ok;
    }

    // 1. Allocate cold SystemBacking RAM block and read back GPU bytes if preservation enabled
    if (e.preserve_on_evict) {
        const std::uint64_t backup_bytes =
            (e.kind == ResourceKind::Texture2D) ? e.tex_total_copy_bytes : e.logical_size;
        if (!e.ram_block.valid()) {
            const Status bst = impl_->memory->allocate(
                MemoryTier::SystemBacking,
                ResidencyClass::Low,
                backup_bytes,
                64ULL,
                e.ram_block);
            if (bst != Status::Ok) {
                return bst;
            }
        }
        if (e.kind == ResourceKind::Buffer) {
            const Status rst = impl_->transfer->readback_buffer(e.d3d_resource.Get(), 0, e.ram_block.cpu_ptr, e.logical_size);
            if (rst != Status::Ok) {
                return rst;
            }
        } else {
            auto* ram_base = static_cast<std::uint8_t*>(e.ram_block.cpu_ptr);
            for (std::uint32_t s = 0; s < static_cast<std::uint32_t>(e.tex_footprints.size()); ++s) {
                const auto& fp = e.tex_footprints[s];
                const Status rst = impl_->transfer->readback_texture_2d(
                    e.d3d_resource.Get(),
                    s,
                    ram_base + fp.Offset,
                    fp.Footprint.RowPitch);
                if (rst != Status::Ok) {
                    return rst;
                }
            }
        }
        e.has_ram_backup = true;
    }

    // 2. Release VRAM resource & block (already synced by readback or deferred via sync manager)
    ComPtr<ID3D12Resource> old_res = std::move(e.d3d_resource);
    MemoryBlock old_vblk = e.vram_block;
    e.vram_block = {};
    e.dirty_hashes.clear();
    e.state = ResourceResidencyState::EvictedToRam;
    impl_->total_demotions += 1;

    MemoryManager* mem = impl_->memory;
    impl_->sync->defer_until_all_queues([old_res = std::move(old_res), old_vblk, mem]() mutable {
        old_res.Reset();
        if (old_vblk.valid() && mem && mem->is_initialized()) {
            mem->free_immediate(old_vblk);
        }
    });

    return Status::Ok;
}

Status ResourceManager::ensure_resident(ResourceHandle handle, std::uint64_t current_frame, FencePoint* out_ready_fence) {
    if (!is_initialized()) return Status::NotInitialized;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    e.last_used_frame = current_frame;
    e.last_used_time = std::chrono::steady_clock::now();
    e.access_count += 1;

    if (e.state != ResourceResidencyState::EvictedToRam) {
        if (out_ready_fence) *out_ready_fence = {};
        return Status::Ok;
    }

    // Allocate fresh VRAM placement
    const Status cst =
        (e.kind == ResourceKind::Texture2D) ? impl_->create_placed_texture2d(e) : impl_->create_placed_buffer(e);
    if (cst != Status::Ok) {
        return cst;
    }

    // Restore backed-up bytes asynchronously via Copy Queue -> GPU-wait on Direct Queue
    FencePoint ready{};
    if (e.has_ram_backup && e.ram_block.valid() && e.ram_block.cpu_ptr) {
        if (e.kind == ResourceKind::Buffer) {
            DirtyUploadResult up{};
            const Status ust = impl_->transfer->upload_buffer_dirty_aware(
                e.d3d_resource.Get(),
                0,
                e.ram_block.cpu_ptr,
                e.logical_size,
                e.dirty_hashes,
                up,
                false);
            if (ust != Status::Ok) {
                return ust;
            }
            ready = up.completion;
        } else {
            const auto* ram_base = static_cast<const std::uint8_t*>(e.ram_block.cpu_ptr);
            for (std::uint32_t s = 0; s < static_cast<std::uint32_t>(e.tex_footprints.size()); ++s) {
                const auto& fp = e.tex_footprints[s];
                FencePoint mip_pt{};
                const Status ust = impl_->transfer->upload_texture_2d(
                    e.d3d_resource.Get(),
                    s,
                    ram_base + fp.Offset,
                    fp.Footprint.RowPitch,
                    mip_pt,
                    false);
                if (ust != Status::Ok) {
                    return ust;
                }
                ready = mip_pt;
            }
        }

        if (ready.value != 0) {
            (void)impl_->sync->gpu_wait(QueueType::Direct, ready);
        }

        // Free cold RAM backing once Copy Queue finishes reading from it
        MemoryBlock old_ram = e.ram_block;
        e.ram_block = {};
        e.has_ram_backup = false;
        MemoryManager* mem = impl_->memory;
        impl_->sync->defer_until(ready, [old_ram, mem]() {
            if (old_ram.valid() && mem && mem->is_initialized()) {
                mem->free_immediate(old_ram);
            }
        });
    }

    impl_->total_promotions += 1;
    if (out_ready_fence) {
        *out_ready_fence = ready;
    }
    return Status::Ok;
}

Status ResourceManager::map_tiles(ResourceHandle handle, std::uint32_t start_tile, std::uint32_t tile_count) {
    if (!is_initialized()) return Status::NotInitialized;
    if (tile_count == 0) return Status::Ok;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    if (e.kind != ResourceKind::TiledStreamingBuffer || start_tile + tile_count > e.total_tiles) {
        return Status::InvalidArgument;
    }

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    for (std::uint32_t t = start_tile; t < start_tile + tile_count; ++t) {
        if (e.mapped_tiles.contains(t)) {
            continue;
        }
        std::uint32_t pool_idx = 0;
        std::uint32_t heap_tile = 0;
        const Status ast = impl_->allocate_tile(pool_idx, heap_tile);
        if (ast != Status::Ok) return ast;

        D3D12_TILED_RESOURCE_COORDINATE coord{};
        coord.X = t;
        D3D12_TILE_REGION_SIZE region{};
        region.NumTiles = 1;
        D3D12_TILE_RANGE_FLAGS range_flag = D3D12_TILE_RANGE_FLAG_NONE;
        UINT range_offset = heap_tile;
        UINT range_tiles = 1;

        copy_q->UpdateTileMappings(
            e.d3d_resource.Get(),
            1,
            &coord,
            &region,
            impl_->tile_pools[pool_idx]->heap.Get(),
            1,
            &range_flag,
            &range_offset,
            &range_tiles,
            D3D12_TILE_MAPPING_FLAG_NONE);

        e.mapped_tiles.emplace(t, std::make_pair(pool_idx, heap_tile));
    }

    FencePoint pt{};
    if (impl_->sync->signal(QueueType::Copy, pt) == Status::Ok) {
        (void)impl_->sync->gpu_wait(QueueType::Direct, pt);
    }
    return Status::Ok;
}

Status ResourceManager::unmap_tiles(ResourceHandle handle, std::uint32_t start_tile, std::uint32_t tile_count) {
    if (!is_initialized()) return Status::NotInitialized;
    if (tile_count == 0) return Status::Ok;

    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end()) return Status::InvalidArgument;
    Impl::Entry& e = *it->second;
    if (e.kind != ResourceKind::TiledStreamingBuffer || start_tile + tile_count > e.total_tiles) {
        return Status::InvalidArgument;
    }

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    std::vector<std::pair<std::uint32_t, std::uint32_t>> freed;

    for (std::uint32_t t = start_tile; t < start_tile + tile_count; ++t) {
        auto mt = e.mapped_tiles.find(t);
        if (mt == e.mapped_tiles.end()) {
            continue;
        }
        D3D12_TILED_RESOURCE_COORDINATE coord{};
        coord.X = t;
        D3D12_TILE_REGION_SIZE region{};
        region.NumTiles = 1;
        D3D12_TILE_RANGE_FLAGS range_flag = D3D12_TILE_RANGE_FLAG_NULL;
        UINT range_tiles = 1;

        copy_q->UpdateTileMappings(
            e.d3d_resource.Get(),
            1,
            &coord,
            &region,
            nullptr,
            1,
            &range_flag,
            nullptr,
            &range_tiles,
            D3D12_TILE_MAPPING_FLAG_NONE);

        freed.push_back(mt->second);
        e.mapped_tiles.erase(mt);
    }

    if (!freed.empty()) {
        impl_->sync->defer_until_all_queues([this, freed = std::move(freed)]() {
            std::lock_guard l(impl_->mutex);
            for (const auto& slot : freed) {
                if (slot.first < impl_->tile_pools.size()) {
                    impl_->tile_pools[slot.first]->free_tiles.push_back(slot.second);
                }
            }
        });
    }
    return Status::Ok;
}

ResidencyPassReport ResourceManager::run_residency_pass(
    std::uint64_t current_frame,
    std::uint64_t soft_vram_limit_bytes,
    std::uint64_t ram_backing_limit_bytes,
    std::uint32_t grace_frames,
    std::uint32_t grace_ms,
    std::size_t max_inspect_per_pass) {
    ResidencyPassReport report{};
    if (!is_initialized()) return report;

    struct Candidate {
        ResourceHandle handle;
        ResourcePriority priority;
        std::uint64_t last_used;
        std::uint64_t size;
    };

    std::vector<Candidate> candidates;
    std::uint64_t resident_vram = 0;
    std::uint64_t cold_ram = 0;
    const auto now = std::chrono::steady_clock::now();

    {
        std::lock_guard lock(impl_->mutex);
        const std::size_t total_entries = impl_->entries.size();
        const std::size_t slice_cap = (max_inspect_per_pass == 0) ? total_entries : max_inspect_per_pass;
        const std::size_t start_idx = (total_entries > 0) ? (impl_->sweep_cursor % total_entries) : 0;
        std::size_t idx = 0;
        std::size_t inspected = 0;

        for (const auto& [h, e] : impl_->entries) {
            if (!e) {
                ++idx;
                continue;
            }
            report.logical_total_bytes += e->logical_size;
            if (e->state == ResourceResidencyState::ResidentVram) {
                if (e->vram_block.tier == MemoryTier::VramLocal) {
                    resident_vram += e->logical_size;
                }
                const bool in_slice = (total_entries <= slice_cap) ||
                                      (idx >= start_idx && inspected < slice_cap);
                if (in_slice) {
                    ++inspected;
                    const auto idle_ms = static_cast<std::uint64_t>(
                        std::chrono::duration_cast<std::chrono::milliseconds>(now - e->last_used_time).count());
                    const bool eligible =
                        (e->kind == ResourceKind::Buffer || e->kind == ResourceKind::Texture2D) &&
                        (e->vram_block.tier == MemoryTier::VramLocal) &&
                        (e->priority != ResourcePriority::Pinned) &&
                        (e->priority != ResourcePriority::Critical) &&
                        (current_frame >= e->last_used_frame + grace_frames) &&
                        (grace_ms == 0 || idle_ms >= grace_ms);
                    if (eligible) {
                        candidates.push_back(Candidate{h, e->priority, e->last_used_frame, e->logical_size});
                    }
                }
            } else if (e->state == ResourceResidencyState::EvictedToRam) {
                cold_ram += e->logical_size;
            }
            ++idx;
        }
        impl_->sweep_cursor = (total_entries > slice_cap) ? ((start_idx + inspected) % total_entries) : 0;
    }

    // Sort: lowest priority (highest enum integer) first, then oldest last_used_frame first (LRU)
    std::sort(candidates.begin(), candidates.end(), [](const Candidate& a, const Candidate& b) {
        if (a.priority != b.priority) {
            return static_cast<std::uint8_t>(a.priority) > static_cast<std::uint8_t>(b.priority);
        }
        return a.last_used < b.last_used;
    });

    for (const Candidate& c : candidates) {
        if (resident_vram <= soft_vram_limit_bytes) {
            break;
        }
        if (ram_backing_limit_bytes > 0 && cold_ram + c.size > ram_backing_limit_bytes) {
            continue; // Respect Windows commit-safe RAM cap
        }
        if (demote_to_ram(c.handle) == Status::Ok) {
            resident_vram = (resident_vram >= c.size) ? (resident_vram - c.size) : 0;
            cold_ram += c.size;
            report.demoted_resources += 1;
            report.bytes_demoted_from_vram += c.size;
        }
    }

    // Reap completed fences and release any emptied VRAM pools back to Windows/D3D12
    impl_->sync->collect_garbage();
    report.trimmed_empty_pools = impl_->memory->trim_empty_pools();
    report.resident_vram_bytes = resident_vram;
    report.cold_ram_backing_bytes = cold_ram;
    return report;
}

ResourceResidencyState ResourceManager::residency_state(ResourceHandle handle) const noexcept {
    if (!is_initialized()) return ResourceResidencyState::EvictedToRam;
    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    return (it != impl_->entries.end() && it->second) ? it->second->state : ResourceResidencyState::EvictedToRam;
}

void ResourceManager::set_vram_buffer_tier_cap(std::uint64_t cap_bytes) noexcept {
    if (!impl_) return;
    std::lock_guard lock(impl_->mutex);
    impl_->vram_buffer_tier_cap_bytes = cap_bytes;
}

MemoryTier ResourceManager::active_tier(ResourceHandle handle) const noexcept {
    if (!is_initialized()) return MemoryTier::SystemBacking;
    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    if (it == impl_->entries.end() || !it->second) return MemoryTier::SystemBacking;
    if (it->second->state == ResourceResidencyState::EvictedToRam) return MemoryTier::SystemBacking;
    return it->second->vram_block.tier;
}

ID3D12Resource* ResourceManager::native_resource(ResourceHandle handle) const noexcept {
    if (!is_initialized()) return nullptr;
    std::lock_guard lock(impl_->mutex);
    auto it = impl_->entries.find(handle);
    return (it != impl_->entries.end() && it->second) ? it->second->d3d_resource.Get() : nullptr;
}

ResourceManagerStats ResourceManager::stats() const noexcept {
    ResourceManagerStats s{};
    if (!impl_) return s;
    std::lock_guard lock(impl_->mutex);
    s.total_demotions = impl_->total_demotions;
    s.total_promotions = impl_->total_promotions;
    for (const auto& [h, e] : impl_->entries) {
        if (!e) continue;
        s.total_resources += 1;
        s.logical_bytes += e->logical_size;
        switch (e->state) {
            case ResourceResidencyState::ResidentVram:
                s.resident_vram_count += 1;
                s.resident_vram_bytes += e->logical_size;
                break;
            case ResourceResidencyState::EvictedToRam:
                s.evicted_ram_count += 1;
                s.cold_ram_bytes += e->logical_size;
                break;
            case ResourceResidencyState::TiledPartial:
                s.tiled_resource_count += 1;
                s.tiled_virtual_bytes += e->logical_size;
                s.tiled_mapped_vram_bytes += static_cast<std::uint64_t>(e->mapped_tiles.size()) * kTileSize;
                break;
        }
    }
    return s;
}

} // namespace xuma
