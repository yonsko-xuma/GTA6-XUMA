#include "xuma/xuma_memory_manager.hpp"

#include <windows.h>
#include <d3d12.h>
#include <wrl/client.h>

#include <algorithm>
#include <cstdlib>
#include <mutex>
#include <vector>

namespace xuma {

namespace {

using Microsoft::WRL::ComPtr;

constexpr std::uint64_t kMiB = 1024ULL * 1024ULL;
constexpr std::uint64_t kPoolBlockSize = 64ULL * kMiB; // 64 MiB default heap granularity
constexpr std::uint64_t kHeapAlign = 65536ULL;         // 64 KiB D3D12 heap alignment

// ABI-exact D3D12_HEAP_TYPE_GPU_UPLOAD (value 5, Agility SDK 1.610+)
constexpr D3D12_HEAP_TYPE kHeapTypeGpuUpload = static_cast<D3D12_HEAP_TYPE>(5);

D3D12_RESIDENCY_PRIORITY to_d3d12_priority(ResidencyClass rc) noexcept {
    switch (rc) {
        case ResidencyClass::Pinned: return D3D12_RESIDENCY_PRIORITY_MAXIMUM;
        case ResidencyClass::High: return D3D12_RESIDENCY_PRIORITY_HIGH;
        case ResidencyClass::Normal: return D3D12_RESIDENCY_PRIORITY_NORMAL;
        case ResidencyClass::Low: return D3D12_RESIDENCY_PRIORITY_LOW;
    }
    return D3D12_RESIDENCY_PRIORITY_NORMAL;
}

} // namespace

struct MemoryManager::Impl {
    struct Pool {
        std::uint32_t id = 0;
        MemoryTier tier = MemoryTier::VramLocal;
        ResidencyClass residency_class = ResidencyClass::Normal;
        ComPtr<ID3D12Heap> heap;
        void* cpu_backing = nullptr;
        bool resident = true;
        bool alive = true;
        TlsfAllocator tlsf;
    };

    ID3D12Device* device = nullptr;
    ComPtr<ID3D12Device1> device1;
    AdapterCapabilities caps{};
    SynchronizationManager* sync = nullptr;

    mutable std::mutex mutex;
    std::vector<std::unique_ptr<Pool>> pools;
    std::uint32_t next_pool_id = 1;
    std::uint64_t total_evicted_pools = 0;
    bool initialized = false;

    Pool* find_pool_locked(std::uint32_t id) const noexcept {
        for (const auto& p : pools) {
            if (p && p->alive && p->id == id) {
                return p.get();
            }
        }
        return nullptr;
    }

    Status create_pool_locked(MemoryTier tier, ResidencyClass rc, std::uint64_t min_size, Pool*& out_pool) {
        const std::uint64_t pool_size =
            ((std::max(min_size, kPoolBlockSize) + kHeapAlign - 1) & ~(kHeapAlign - 1));

        auto pool = std::make_unique<Pool>();
        pool->id = next_pool_id++;
        pool->tier = tier;
        pool->residency_class = rc;
        pool->tlsf.reset(pool_size);

        if (tier == MemoryTier::SystemBacking) {
            void* mem = VirtualAlloc(nullptr, static_cast<SIZE_T>(pool_size), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            if (!mem) {
                return Status::OutOfMemory;
            }
            pool->cpu_backing = mem;
            pool->resident = true;
        } else {
            D3D12_HEAP_DESC hd{};
            hd.SizeInBytes = pool_size;
            hd.Alignment = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
            hd.Flags = (caps.resource_heap_tier >= 2) ? D3D12_HEAP_FLAG_ALLOW_ALL_BUFFERS_AND_TEXTURES
                                                      : D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;

            switch (tier) {
                case MemoryTier::VramLocal:
                    hd.Properties.Type = D3D12_HEAP_TYPE_DEFAULT;
                    break;
                case MemoryTier::VramUploadReBar:
                    hd.Properties.Type = caps.gpu_upload_heap_supported ? kHeapTypeGpuUpload : D3D12_HEAP_TYPE_UPLOAD;
                    hd.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
                    break;
                case MemoryTier::SystemCoherent:
                    hd.Properties.Type = D3D12_HEAP_TYPE_UPLOAD;
                    hd.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
                    break;
                case MemoryTier::SystemBacking:
                    break;
            }

            if (FAILED(device->CreateHeap(&hd, IID_PPV_ARGS(&pool->heap)))) {
                return Status::OutOfMemory;
            }

            // Apply D3D12 residency priority so WDDM respects our tier classification
            if (device1) {
                ID3D12Pageable* pageable = pool->heap.Get();
                D3D12_RESIDENCY_PRIORITY prio = to_d3d12_priority(rc);
                (void)device1->SetResidencyPriority(1, &pageable, &prio);
            }
            pool->resident = true;
        }

        out_pool = pool.get();
        pools.push_back(std::move(pool));
        return Status::Ok;
    }
};

MemoryManager::MemoryManager() : impl_(std::make_unique<Impl>()) {}

MemoryManager::~MemoryManager() {
    shutdown();
}

Status MemoryManager::initialize(ID3D12Device* device, const AdapterCapabilities& caps, SynchronizationManager* sync) {
    shutdown();
    if (!device || !sync) {
        return Status::InvalidArgument;
    }
    impl_->device = device;
    (void)device->QueryInterface(IID_PPV_ARGS(&impl_->device1));
    impl_->caps = caps;
    impl_->sync = sync;
    impl_->initialized = true;
    return Status::Ok;
}

void MemoryManager::shutdown() noexcept {
    if (!impl_) {
        return;
    }
    if (impl_->sync && impl_->sync->is_initialized()) {
        (void)impl_->sync->wait_idle(3000);
    }

    std::vector<std::unique_ptr<Impl::Pool>> to_release;
    {
        std::lock_guard lock(impl_->mutex);
        to_release.swap(impl_->pools);
        impl_->initialized = false;
    }

    for (auto& p : to_release) {
        if (!p) continue;
        if (p->cpu_backing) {
            VirtualFree(p->cpu_backing, 0, MEM_RELEASE);
            p->cpu_backing = nullptr;
        }
        p->heap.Reset();
    }

    impl_->device1.Reset();
    impl_->device = nullptr;
    impl_->sync = nullptr;
}

bool MemoryManager::is_initialized() const noexcept {
    return impl_ && impl_->initialized;
}

Status MemoryManager::allocate(
    MemoryTier tier,
    ResidencyClass residency_class,
    std::uint64_t size,
    std::uint64_t alignment,
    MemoryBlock& out_block) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    if (size == 0) {
        return Status::InvalidArgument;
    }

    // Fallback gracefully if ReBAR is requested on hardware without GPUUploadHeapSupported
    const MemoryTier eff_tier =
        (tier == MemoryTier::VramUploadReBar && !impl_->caps.gpu_upload_heap_supported)
            ? MemoryTier::SystemCoherent
            : tier;

    std::lock_guard lock(impl_->mutex);

    // Try existing resident pools matching (tier, residency_class)
    for (auto& pool : impl_->pools) {
        if (!pool || !pool->alive || !pool->resident) continue;
        if (pool->tier != eff_tier || pool->residency_class != residency_class) continue;

        const TlsfBlockHandle h = pool->tlsf.allocate(size, alignment);
        if (h.valid()) {
            out_block.pool_id = pool->id;
            out_block.tier = eff_tier;
            out_block.residency_class = residency_class;
            out_block.tlsf_handle = h;
            out_block.native_heap = pool->heap.Get();
            out_block.cpu_ptr = pool->cpu_backing
                                    ? static_cast<std::uint8_t*>(pool->cpu_backing) + h.offset
                                    : nullptr;
            out_block.heap_offset = h.offset;
            out_block.size = h.size;
            return Status::Ok;
        }
    }

    // No pool had space: allocate a new backing pool
    Impl::Pool* new_pool = nullptr;
    const Status cst = impl_->create_pool_locked(eff_tier, residency_class, size + alignment, new_pool);
    if (cst != Status::Ok || !new_pool) {
        return cst;
    }

    const TlsfBlockHandle h = new_pool->tlsf.allocate(size, alignment);
    if (!h.valid()) {
        return Status::OutOfMemory;
    }

    out_block.pool_id = new_pool->id;
    out_block.tier = eff_tier;
    out_block.residency_class = residency_class;
    out_block.tlsf_handle = h;
    out_block.native_heap = new_pool->heap.Get();
    out_block.cpu_ptr = new_pool->cpu_backing
                            ? static_cast<std::uint8_t*>(new_pool->cpu_backing) + h.offset
                            : nullptr;
    out_block.heap_offset = h.offset;
    out_block.size = h.size;
    return Status::Ok;
}

void MemoryManager::free_immediate(const MemoryBlock& block) {
    if (!is_initialized() || !block.valid()) {
        return;
    }
    std::lock_guard lock(impl_->mutex);
    if (Impl::Pool* pool = impl_->find_pool_locked(block.pool_id)) {
        (void)pool->tlsf.free(block.tlsf_handle);
    }
}

void MemoryManager::free_deferred(const MemoryBlock& block) {
    if (!is_initialized() || !block.valid()) {
        return;
    }
    if (block.tier == MemoryTier::SystemBacking) {
        free_immediate(block);
        return;
    }
    impl_->sync->defer_until_all_queues([this, block]() {
        free_immediate(block);
    });
}

Status MemoryManager::evict_pool(std::uint32_t pool_id) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    ComPtr<ID3D12Heap> heap;
    {
        std::lock_guard lock(impl_->mutex);
        Impl::Pool* pool = impl_->find_pool_locked(pool_id);
        if (!pool) return Status::InvalidArgument;
        if (pool->residency_class == ResidencyClass::Pinned) return Status::InvalidArgument;
        if (!pool->heap || !pool->resident) return Status::Ok;
        heap = pool->heap;
    }

    ID3D12Pageable* pageable = heap.Get();
    if (FAILED(impl_->device->Evict(1, &pageable))) {
        return Status::InternalError;
    }

    std::lock_guard lock(impl_->mutex);
    if (Impl::Pool* pool = impl_->find_pool_locked(pool_id)) {
        pool->resident = false;
        ++impl_->total_evicted_pools;
    }
    return Status::Ok;
}

Status MemoryManager::make_pool_resident(std::uint32_t pool_id) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    ComPtr<ID3D12Heap> heap;
    {
        std::lock_guard lock(impl_->mutex);
        Impl::Pool* pool = impl_->find_pool_locked(pool_id);
        if (!pool) return Status::InvalidArgument;
        if (!pool->heap || pool->resident) return Status::Ok;
        heap = pool->heap;
    }

    ID3D12Pageable* pageable = heap.Get();
    if (FAILED(impl_->device->MakeResident(1, &pageable))) {
        return Status::OutOfMemory;
    }

    std::lock_guard lock(impl_->mutex);
    if (Impl::Pool* pool = impl_->find_pool_locked(pool_id)) {
        pool->resident = true;
    }
    return Status::Ok;
}

bool MemoryManager::is_pool_resident(std::uint32_t pool_id) const noexcept {
    if (!is_initialized()) return false;
    std::lock_guard lock(impl_->mutex);
    const Impl::Pool* pool = impl_->find_pool_locked(pool_id);
    return pool ? pool->resident : false;
}

std::uint32_t MemoryManager::trim_empty_pools() {
    if (!is_initialized()) {
        return 0;
    }
    std::vector<std::unique_ptr<Impl::Pool>> empty_pools;
    {
        std::lock_guard lock(impl_->mutex);
        std::vector<std::unique_ptr<Impl::Pool>> kept;
        kept.reserve(impl_->pools.size());
        for (auto& p : impl_->pools) {
            if (p && p->alive && p->tlsf.empty()) {
                p->alive = false;
                empty_pools.push_back(std::move(p));
            } else {
                kept.push_back(std::move(p));
            }
        }
        impl_->pools.swap(kept);
    }

    const std::uint32_t count = static_cast<std::uint32_t>(empty_pools.size());
    if (count > 0) {
        // Defer COM/VirtualFree release until GPU finishes all in-flight references
        auto shared_vec = std::make_shared<std::vector<std::unique_ptr<Impl::Pool>>>(std::move(empty_pools));
        impl_->sync->defer_until_all_queues([shared_vec]() {
            for (auto& p : *shared_vec) {
                if (p && p->cpu_backing) {
                    VirtualFree(p->cpu_backing, 0, MEM_RELEASE);
                    p->cpu_backing = nullptr;
                }
                if (p) p->heap.Reset();
            }
        });
    }
    return count;
}

MemoryManagerStats MemoryManager::stats() const noexcept {
    MemoryManagerStats out{};
    if (!impl_) return out;

    std::lock_guard lock(impl_->mutex);
    out.total_evicted_pools = impl_->total_evicted_pools;

    auto accumulate = [](MemoryTierStats& dst, const Impl::Pool& p) {
        const TlsfStats ts = p.tlsf.stats();
        dst.pool_count += 1;
        if (p.resident) dst.resident_pool_count += 1;
        dst.reserved_bytes += ts.capacity_bytes;
        dst.allocated_bytes += ts.used_bytes;
        dst.live_blocks += ts.live_allocations;
        dst.avg_fragmentation += ts.fragmentation_ratio();
    };

    for (const auto& p : impl_->pools) {
        if (!p || !p->alive) continue;
        switch (p->tier) {
            case MemoryTier::VramLocal: accumulate(out.vram_local, *p); break;
            case MemoryTier::VramUploadReBar: accumulate(out.vram_rebar, *p); break;
            case MemoryTier::SystemCoherent: accumulate(out.system_coherent, *p); break;
            case MemoryTier::SystemBacking: accumulate(out.system_backing, *p); break;
        }
    }

    auto finalize = [](MemoryTierStats& s) {
        if (s.pool_count > 0) {
            s.avg_fragmentation /= static_cast<double>(s.pool_count);
        }
    };
    finalize(out.vram_local);
    finalize(out.vram_rebar);
    finalize(out.system_coherent);
    finalize(out.system_backing);
    return out;
}

} // namespace xuma
