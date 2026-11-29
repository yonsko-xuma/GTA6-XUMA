#include "xuma/xuma_tlsf.hpp"

#include <algorithm>
#include <bit>

namespace xuma {

namespace {

inline bool is_power_of_two(std::uint64_t v) noexcept {
    return v != 0 && (v & (v - 1)) == 0;
}

inline std::uint64_t align_up(std::uint64_t v, std::uint64_t align) noexcept {
    return (v + align - 1) & ~(align - 1);
}

inline std::uint32_t msb_u64(std::uint64_t v) noexcept {
    return 63u - static_cast<std::uint32_t>(std::countl_zero(v));
}

inline std::uint32_t lsb_u64(std::uint64_t v) noexcept {
    return static_cast<std::uint32_t>(std::countr_zero(v));
}

inline std::uint32_t lsb_u32(std::uint32_t v) noexcept {
    return static_cast<std::uint32_t>(std::countr_zero(v));
}

} // namespace

TlsfAllocator::TlsfAllocator(std::uint64_t capacity_bytes) {
    reset(capacity_bytes);
}

void TlsfAllocator::reset(std::uint64_t capacity_bytes) {
    capacity_ = capacity_bytes;
    used_bytes_ = 0;
    live_allocations_ = 0;
    free_block_count_ = 0;
    fl_bitmap_ = 0;
    for (std::uint32_t i = 0; i < kFlCount; ++i) {
        sl_bitmap_[i] = 0;
        for (std::uint32_t j = 0; j < kSlCount; ++j) {
            free_heads_[i][j] = kInvalid;
        }
    }
    nodes_.clear();
    recycled_nodes_.clear();

    if (capacity_bytes > 0) {
        const std::uint32_t root = alloc_node();
        nodes_[root].offset = 0;
        nodes_[root].size = capacity_bytes;
        nodes_[root].prev_phys = kInvalid;
        nodes_[root].next_phys = kInvalid;
        insert_free(root);
    }
}

void TlsfAllocator::mapping_insert(std::uint64_t size, std::uint32_t& fl, std::uint32_t& sl) noexcept {
    if (size < kMinBlock) {
        fl = 0;
        sl = static_cast<std::uint32_t>(size / (kMinBlock / kSlCount));
        if (sl >= kSlCount) sl = kSlCount - 1;
        return;
    }
    const std::uint32_t bit = msb_u64(size);
    const std::uint32_t min_bit = msb_u64(kMinBlock); // 8
    fl = std::min(bit - min_bit + 1, kFlCount - 1);
    const std::uint32_t shift = (bit >= kSlLog2) ? (bit - kSlLog2) : 0;
    sl = static_cast<std::uint32_t>((size >> shift) & (kSlCount - 1));
}

void TlsfAllocator::mapping_search(std::uint64_t size, std::uint32_t& fl, std::uint32_t& sl) noexcept {
    if (size >= kMinBlock) {
        const std::uint32_t bit = msb_u64(size);
        const std::uint32_t shift = (bit >= kSlLog2) ? (bit - kSlLog2) : 0;
        const std::uint64_t round = (1ULL << shift) - 1ULL;
        if (size <= UINT64_MAX - round) {
            size += round;
        }
    }
    mapping_insert(size, fl, sl);
}

std::uint32_t TlsfAllocator::alloc_node() {
    if (!recycled_nodes_.empty()) {
        const std::uint32_t idx = recycled_nodes_.back();
        recycled_nodes_.pop_back();
        nodes_[idx] = Node{};
        nodes_[idx].in_use = true;
        return idx;
    }
    const std::uint32_t idx = static_cast<std::uint32_t>(nodes_.size());
    Node n{};
    n.in_use = true;
    nodes_.push_back(n);
    return idx;
}

void TlsfAllocator::release_node(std::uint32_t idx) {
    nodes_[idx] = Node{};
    recycled_nodes_.push_back(idx);
}

void TlsfAllocator::insert_free(std::uint32_t idx) {
    std::uint32_t fl = 0, sl = 0;
    mapping_insert(nodes_[idx].size, fl, sl);

    const std::uint32_t head = free_heads_[fl][sl];
    nodes_[idx].is_free = true;
    nodes_[idx].prev_free = kInvalid;
    nodes_[idx].next_free = head;
    if (head != kInvalid) {
        nodes_[head].prev_free = idx;
    }
    free_heads_[fl][sl] = idx;
    fl_bitmap_ |= (1ULL << fl);
    sl_bitmap_[fl] |= (1u << sl);
    ++free_block_count_;
}

void TlsfAllocator::remove_free(std::uint32_t idx) {
    std::uint32_t fl = 0, sl = 0;
    mapping_insert(nodes_[idx].size, fl, sl);

    const std::uint32_t prev = nodes_[idx].prev_free;
    const std::uint32_t next = nodes_[idx].next_free;
    if (prev != kInvalid) {
        nodes_[prev].next_free = next;
    } else {
        free_heads_[fl][sl] = next;
    }
    if (next != kInvalid) {
        nodes_[next].prev_free = prev;
    }

    nodes_[idx].is_free = false;
    nodes_[idx].prev_free = kInvalid;
    nodes_[idx].next_free = kInvalid;

    if (free_heads_[fl][sl] == kInvalid) {
        sl_bitmap_[fl] &= ~(1u << sl);
        if (sl_bitmap_[fl] == 0) {
            fl_bitmap_ &= ~(1ULL << fl);
        }
    }
    --free_block_count_;
}

std::uint32_t TlsfAllocator::find_suitable_free(std::uint64_t min_size) const noexcept {
    std::uint32_t fl = 0, sl = 0;
    mapping_search(min_size, fl, sl);

    std::uint32_t sl_map = sl_bitmap_[fl] & (~0u << sl);
    if (sl_map == 0) {
        const std::uint64_t fl_map = fl_bitmap_ & (~0ULL << (fl + 1));
        if (fl_map == 0) {
            return kInvalid;
        }
        fl = lsb_u64(fl_map);
        sl_map = sl_bitmap_[fl];
    }
    sl = lsb_u32(sl_map);
    return free_heads_[fl][sl];
}

TlsfBlockHandle TlsfAllocator::allocate(std::uint64_t size, std::uint64_t alignment) {
    if (size == 0 || !is_power_of_two(alignment)) {
        return {};
    }
    const std::uint64_t eff_align = std::max<std::uint64_t>(alignment, 1ULL);
    const std::uint64_t req_size = align_up(size, 64ULL);

    // First try exact-fit search; if alignment padding requires more room, search with alignment slack.
    std::uint32_t idx = find_suitable_free(req_size);
    if (idx != kInvalid) {
        const std::uint64_t aligned_off = align_up(nodes_[idx].offset, eff_align);
        const std::uint64_t pad = aligned_off - nodes_[idx].offset;
        if (pad + req_size > nodes_[idx].size) {
            idx = find_suitable_free(req_size + eff_align);
        }
    }
    if (idx == kInvalid) {
        return {};
    }

    remove_free(idx);

    const std::uint64_t block_off = nodes_[idx].offset;
    const std::uint64_t block_size = nodes_[idx].size;
    const std::uint64_t aligned_off = align_up(block_off, eff_align);
    const std::uint64_t pad = aligned_off - block_off;

    if (pad + req_size > block_size) {
        // Restore and fail cleanly (should not happen when slack search succeeded)
        insert_free(idx);
        return {};
    }

    // Split leading alignment padding into its own free block if worthwhile
    std::uint32_t alloc_idx = idx;
    std::uint64_t kept_pad = pad;
    if (pad >= kMinBlock) {
        const std::uint32_t lead = alloc_node();
        const std::uint32_t orig_prev = nodes_[idx].prev_phys;

        nodes_[lead].offset = block_off;
        nodes_[lead].size = pad;
        nodes_[lead].prev_phys = orig_prev;
        nodes_[lead].next_phys = idx;
        if (orig_prev != kInvalid) {
            nodes_[orig_prev].next_phys = lead;
        }

        nodes_[idx].offset = aligned_off;
        nodes_[idx].size = block_size - pad;
        nodes_[idx].prev_phys = lead;
        insert_free(lead);
        kept_pad = 0;
    }

    // Split trailing remainder into a new free block
    const std::uint64_t used_span = kept_pad + req_size;
    const std::uint64_t rem = nodes_[alloc_idx].size - used_span;
    if (rem >= kMinBlock) {
        const std::uint32_t tail = alloc_node();
        const std::uint32_t orig_next = nodes_[alloc_idx].next_phys;

        nodes_[tail].offset = nodes_[alloc_idx].offset + used_span;
        nodes_[tail].size = rem;
        nodes_[tail].prev_phys = alloc_idx;
        nodes_[tail].next_phys = orig_next;
        if (orig_next != kInvalid) {
            nodes_[orig_next].prev_phys = tail;
        }

        nodes_[alloc_idx].size = used_span;
        nodes_[alloc_idx].next_phys = tail;
        insert_free(tail);
    }

    used_bytes_ += nodes_[alloc_idx].size;
    ++live_allocations_;

    TlsfBlockHandle handle{};
    handle.index = alloc_idx;
    handle.offset = nodes_[alloc_idx].offset + kept_pad;
    handle.size = nodes_[alloc_idx].size - kept_pad;
    handle.padding = kept_pad;
    return handle;
}

bool TlsfAllocator::free(const TlsfBlockHandle& handle) {
    if (!handle.valid() || handle.index >= nodes_.size()) {
        return false;
    }
    std::uint32_t idx = handle.index;
    if (!nodes_[idx].in_use || nodes_[idx].is_free) {
        return false;
    }

    used_bytes_ -= nodes_[idx].size;
    --live_allocations_;

    // Coalesce with previous physical block if free
    const std::uint32_t prev = nodes_[idx].prev_phys;
    if (prev != kInvalid && nodes_[prev].is_free) {
        remove_free(prev);
        nodes_[prev].size += nodes_[idx].size;
        nodes_[prev].next_phys = nodes_[idx].next_phys;
        if (nodes_[idx].next_phys != kInvalid) {
            nodes_[nodes_[idx].next_phys].prev_phys = prev;
        }
        release_node(idx);
        idx = prev;
    }

    // Coalesce with next physical block if free
    const std::uint32_t next = nodes_[idx].next_phys;
    if (next != kInvalid && nodes_[next].is_free) {
        remove_free(next);
        nodes_[idx].size += nodes_[next].size;
        nodes_[idx].next_phys = nodes_[next].next_phys;
        if (nodes_[next].next_phys != kInvalid) {
            nodes_[nodes_[next].next_phys].prev_phys = idx;
        }
        release_node(next);
    }

    insert_free(idx);
    return true;
}

TlsfStats TlsfAllocator::stats() const noexcept {
    TlsfStats s{};
    s.capacity_bytes = capacity_;
    s.used_bytes = used_bytes_;
    s.free_bytes = capacity_ >= used_bytes_ ? (capacity_ - used_bytes_) : 0;
    s.live_allocations = live_allocations_;
    s.free_block_count = free_block_count_;

    if (fl_bitmap_ != 0) {
        const std::uint32_t top_fl = msb_u64(fl_bitmap_);
        const std::uint32_t top_sl = 31u - static_cast<std::uint32_t>(std::countl_zero(sl_bitmap_[top_fl]));
        std::uint64_t best = 0;
        for (std::uint32_t cur = free_heads_[top_fl][top_sl]; cur != kInvalid; cur = nodes_[cur].next_free) {
            best = std::max(best, nodes_[cur].size);
        }
        s.largest_free_block_bytes = best;
    }
    return s;
}

} // namespace xuma
