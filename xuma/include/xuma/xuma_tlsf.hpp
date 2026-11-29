#pragma once

#include <cstdint>
#include <vector>

namespace xuma {

struct TlsfBlockHandle {
    std::uint32_t index = UINT32_MAX;
    std::uint64_t offset = 0;
    std::uint64_t size = 0;
    std::uint64_t padding = 0; ///< Alignment padding preceding `offset`

    bool valid() const noexcept { return index != UINT32_MAX; }
};

struct TlsfStats {
    std::uint64_t capacity_bytes = 0;
    std::uint64_t used_bytes = 0;
    std::uint64_t free_bytes = 0;
    std::uint64_t largest_free_block_bytes = 0;
    std::uint32_t live_allocations = 0;
    std::uint32_t free_block_count = 0;

    double fragmentation_ratio() const noexcept {
        if (free_bytes == 0) return 0.0;
        return 1.0 - (static_cast<double>(largest_free_block_bytes) / static_cast<double>(free_bytes));
    }
};

/// Two-Level Segregated Fit (TLSF) O(1) sub-allocator for GPU heaps and RAM backing pools.
/// Pure CPU metadata allocator: never touches raw heap memory, so it works seamlessly with
/// GPU-only VRAM heaps (`D3D12_HEAP_TYPE_DEFAULT`), ReBAR heaps, or system RAM pools.
class TlsfAllocator {
public:
    TlsfAllocator() = default;
    explicit TlsfAllocator(std::uint64_t capacity_bytes);

    void reset(std::uint64_t capacity_bytes);

    /// Allocate `size` bytes aligned to `alignment` (must be power of two, >= 1).
    TlsfBlockHandle allocate(std::uint64_t size, std::uint64_t alignment = 256);

    /// Free a previously allocated block and coalesce with adjacent physical free blocks in O(1).
    bool free(const TlsfBlockHandle& handle);

    TlsfStats stats() const noexcept;
    std::uint64_t capacity() const noexcept { return capacity_; }
    std::uint64_t used_bytes() const noexcept { return used_bytes_; }
    bool empty() const noexcept { return live_allocations_ == 0; }

private:
    static constexpr std::uint32_t kInvalid = UINT32_MAX;
    static constexpr std::uint32_t kFlCount = 34;       // Up to 2^34 (16 GiB per pool)
    static constexpr std::uint32_t kSlLog2 = 4;         // 16 second-level subdivisions
    static constexpr std::uint32_t kSlCount = 1u << kSlLog2;
    static constexpr std::uint64_t kMinBlock = 256ULL;  // D3D12 constant buffer / sub-block granularity

    struct Node {
        std::uint64_t offset = 0;
        std::uint64_t size = 0;
        std::uint32_t prev_phys = kInvalid;
        std::uint32_t next_phys = kInvalid;
        std::uint32_t prev_free = kInvalid;
        std::uint32_t next_free = kInvalid;
        bool is_free = false;
        bool in_use = false;
    };

    static void mapping_insert(std::uint64_t size, std::uint32_t& fl, std::uint32_t& sl) noexcept;
    static void mapping_search(std::uint64_t size, std::uint32_t& fl, std::uint32_t& sl) noexcept;

    std::uint32_t alloc_node();
    void release_node(std::uint32_t idx);
    void insert_free(std::uint32_t idx);
    void remove_free(std::uint32_t idx);
    std::uint32_t find_suitable_free(std::uint64_t min_size) const noexcept;

    std::uint64_t capacity_ = 0;
    std::uint64_t used_bytes_ = 0;
    std::uint32_t live_allocations_ = 0;
    std::uint32_t free_block_count_ = 0;

    std::uint64_t fl_bitmap_ = 0;
    std::uint32_t sl_bitmap_[kFlCount]{};
    std::uint32_t free_heads_[kFlCount][kSlCount]{};

    std::vector<Node> nodes_;
    std::vector<std::uint32_t> recycled_nodes_;
};

} // namespace xuma
