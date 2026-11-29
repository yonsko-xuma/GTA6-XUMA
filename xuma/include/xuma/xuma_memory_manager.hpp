#pragma once

#include "xuma/xuma_sync_manager.hpp"
#include "xuma/xuma_tlsf.hpp"
#include "xuma/xuma_types.hpp"

#include <cstdint>
#include <memory>

struct ID3D12Device;
struct ID3D12Heap;

namespace xuma {

/// Priority class used to segregate D3D12 heaps so residency eviction never evicts pinned resources.
enum class ResidencyClass : std::uint8_t {
    Pinned = 0,   ///< Render targets, depth buffers, critical UI — never evicted
    High = 1,     ///< Active geometry / visible textures
    Normal = 2,   ///< General world textures & buffers
    Low = 3,      ///< Streaming / distant LODs — first candidates for Evict()
};

struct MemoryBlock {
    std::uint32_t pool_id = UINT32_MAX;
    MemoryTier tier = MemoryTier::VramLocal;
    ResidencyClass residency_class = ResidencyClass::Normal;
    TlsfBlockHandle tlsf_handle{};
    ID3D12Heap* native_heap = nullptr; ///< Non-null for GPU-backed tiers (VramLocal / ReBAR / SystemCoherent)
    void* cpu_ptr = nullptr;           ///< Non-null for SystemBacking (and mapped coherent pools)
    std::uint64_t heap_offset = 0;
    std::uint64_t size = 0;

    bool valid() const noexcept { return pool_id != UINT32_MAX && tlsf_handle.valid(); }
};

struct MemoryTierStats {
    std::uint64_t pool_count = 0;
    std::uint64_t resident_pool_count = 0;
    std::uint64_t reserved_bytes = 0;
    std::uint64_t allocated_bytes = 0;
    std::uint32_t live_blocks = 0;
    double avg_fragmentation = 0.0;
};

struct MemoryManagerStats {
    MemoryTierStats vram_local{};
    MemoryTierStats vram_rebar{};
    MemoryTierStats system_coherent{};
    MemoryTierStats system_backing{};
    std::uint64_t total_evicted_pools = 0;
};

/// Multi-tier TLSF GPU/RAM Memory Manager.
/// Segregates D3D12 heaps by (MemoryTier, ResidencyClass) so WDDM `Evict()`/`MakeResident()`
/// and `SetResidencyPriority()` can manage VRAM cleanly without touching pinned heaps.
class MemoryManager {
public:
    MemoryManager();
    ~MemoryManager();

    MemoryManager(const MemoryManager&) = delete;
    MemoryManager& operator=(const MemoryManager&) = delete;

    Status initialize(ID3D12Device* device, const AdapterCapabilities& caps, SynchronizationManager* sync);
    void shutdown() noexcept;

    bool is_initialized() const noexcept;

    /// Allocate a sub-block in the requested memory tier & residency class (creates a new pool heap if needed).
    Status allocate(
        MemoryTier tier,
        ResidencyClass residency_class,
        std::uint64_t size,
        std::uint64_t alignment,
        MemoryBlock& out_block);

    /// Free immediately (CPU-only backing) or defer until GPU fences pass (VRAM/GPU heaps).
    void free_deferred(const MemoryBlock& block);
    void free_immediate(const MemoryBlock& block);

    /// Residency controls operating on underlying D3D12 pool heaps (real WDDM MakeResident / Evict).
    Status evict_pool(std::uint32_t pool_id);
    Status make_pool_resident(std::uint32_t pool_id);
    bool is_pool_resident(std::uint32_t pool_id) const noexcept;

    /// Release completely empty pools back to D3D12 / OS to reduce commit & VRAM footprint.
    std::uint32_t trim_empty_pools();

    MemoryManagerStats stats() const noexcept;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace xuma
