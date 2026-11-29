#include "xuma/xuma_transfer_manager.hpp"

#include <windows.h>
#include <d3d12.h>
#include <immintrin.h>
#include <intrin.h>
#include <wrl/client.h>

#include <algorithm>
#include <array>
#include <cstring>
#include <mutex>

namespace xuma {

namespace {

using Microsoft::WRL::ComPtr;

constexpr std::size_t kUploadSlots = 16;
constexpr std::uint64_t kRingAlign = 64ULL;
constexpr std::uint64_t kDirtyChunkSize = 64ULL;
constexpr std::uint64_t kMaxChunkPerSubmit = 8ULL * 1024ULL * 1024ULL; // 8 MiB slice (anti-TDR)

inline std::uint64_t align_up(std::uint64_t v, std::uint64_t a) noexcept {
    return (v + a - 1) & ~(a - 1);
}

inline std::uint64_t fnv1a_64(const std::uint8_t* data, std::size_t len) noexcept {
    std::uint64_t h = 14695981039346656037ULL;
    for (std::size_t i = 0; i < len; ++i) {
        h ^= static_cast<std::uint64_t>(data[i]);
        h *= 1099511628211ULL;
    }
    return h;
}

bool probe_avx2_once() noexcept {
    int info[4]{};
    __cpuid(info, 0);
    if (info[0] < 7) return false;
    int info1[4]{};
    __cpuid(info1, 1);
    if ((info1[2] & (1 << 27)) == 0 || (info1[2] & (1 << 28)) == 0) return false;
    if ((_xgetbv(0) & 0x6ULL) != 0x6ULL) return false;
    int info7[4]{};
    __cpuidex(info7, 7, 0);
    return (info7[1] & (1 << 5)) != 0;
}

inline void append_span(std::vector<ByteSpan>& spans, std::uint64_t off, std::uint64_t len, std::uint64_t gap) {
    if (len == 0) return;
    if (!spans.empty()) {
        auto& back = spans.back();
        if (off <= back.offset + back.length + gap) {
            const std::uint64_t new_end = std::max(back.offset + back.length, off + len);
            back.length = new_end - back.offset;
            return;
        }
    }
    spans.push_back(ByteSpan{off, len});
}

} // namespace

bool cpu_supports_avx2() noexcept {
    static const bool kHasAvx2 = probe_avx2_once();
    return kHasAvx2;
}

std::vector<ByteSpan> compute_dirty_spans_simd(
    const void* prev_data,
    const void* curr_data,
    std::uint64_t byte_size,
    std::uint64_t gap_coalesce_bytes) {
    std::vector<ByteSpan> spans;
    if (!prev_data || !curr_data || byte_size == 0) {
        return spans;
    }
    const auto* a = static_cast<const std::uint8_t*>(prev_data);
    const auto* b = static_cast<const std::uint8_t*>(curr_data);
    std::uint64_t i = 0;

    if (cpu_supports_avx2() && byte_size >= 256) {
        while (i + 256 <= byte_size) {
            std::uint64_t diff_mask = 0;
            for (int k = 0; k < 8; ++k) {
                const __m256i va = _mm256_loadu_si256(reinterpret_cast<const __m256i*>(a + i + static_cast<std::uint64_t>(k) * 32ULL));
                const __m256i vb = _mm256_loadu_si256(reinterpret_cast<const __m256i*>(b + i + static_cast<std::uint64_t>(k) * 32ULL));
                const __m256i eq = _mm256_cmpeq_epi32(va, vb);
                const std::uint8_t eq_bits = static_cast<std::uint8_t>(_mm256_movemask_ps(_mm256_castsi256_ps(eq)));
                const std::uint8_t neq_bits = static_cast<std::uint8_t>(~eq_bits);
                diff_mask |= static_cast<std::uint64_t>(neq_bits) << (k * 8);
            }
            while (diff_mask != 0) {
                unsigned long first = 0;
                _BitScanForward64(&first, diff_mask);
                const std::uint64_t shifted = diff_mask >> first;
                unsigned long run_len = 0;
                if (~shifted == 0) {
                    run_len = 64u - first;
                } else {
                    _BitScanForward64(&run_len, ~shifted);
                }
                append_span(spans, i + static_cast<std::uint64_t>(first) * 4ULL, static_cast<std::uint64_t>(run_len) * 4ULL, gap_coalesce_bytes);
                if (first + run_len >= 64u) {
                    break;
                }
                diff_mask &= (~0ULL) << (first + run_len);
            }
            i += 256;
        }
    }

    while (i + 4 <= byte_size) {
        if (std::memcmp(a + i, b + i, 4) != 0) {
            append_span(spans, i, 4, gap_coalesce_bytes);
        }
        i += 4;
    }
    if (i < byte_size && std::memcmp(a + i, b + i, static_cast<std::size_t>(byte_size - i)) != 0) {
        append_span(spans, i, byte_size - i, gap_coalesce_bytes);
    }
    return spans;
}

struct TransferManager::Impl {
    struct Slot {
        ComPtr<ID3D12CommandAllocator> allocator;
        ComPtr<ID3D12GraphicsCommandList> list;
        FencePoint in_flight{};
    };

    ID3D12Device* device = nullptr;
    SynchronizationManager* sync = nullptr;

    ComPtr<ID3D12Resource> upload_ring;
    std::uint8_t* upload_mapped = nullptr;
    std::uint64_t ring_capacity = 0;
    std::uint64_t ring_head = 0;

    ComPtr<ID3D12Resource> readback_buf;
    std::uint8_t* readback_mapped = nullptr;
    std::uint64_t readback_capacity = 0;

    std::array<Slot, kUploadSlots> slots{};
    std::size_t next_slot = 0;

    mutable std::mutex mutex;
    TransferStats stats{};
    bool initialized = false;

    Status acquire_slot(Slot*& out_slot) {
        Slot& s = slots[next_slot];
        next_slot = (next_slot + 1) % kUploadSlots;
        if (s.in_flight.value != 0 && !sync->is_completed(s.in_flight)) {
            const Status wst = sync->cpu_wait(s.in_flight, 5000);
            if (wst != Status::Ok) {
                return wst;
            }
        }
        if (FAILED(s.allocator->Reset())) {
            return Status::InternalError;
        }
        if (FAILED(s.list->Reset(s.allocator.Get(), nullptr))) {
            return Status::InternalError;
        }
        out_slot = &s;
        return Status::Ok;
    }

    std::uint64_t allocate_ring_space(std::uint64_t bytes, std::uint64_t alignment = kRingAlign) {
        const std::uint64_t align_mask = std::max(alignment, kRingAlign);
        const std::uint64_t aligned_head = align_up(ring_head, align_mask);
        const std::uint64_t aligned_size = align_up(bytes, kRingAlign);
        if (aligned_head + aligned_size > ring_capacity) {
            // Wrap around: wait for Copy queue idle so we never overwrite in-flight staging data
            FencePoint barrier{};
            if (sync->signal(QueueType::Copy, barrier) == Status::Ok) {
                (void)sync->cpu_wait(barrier, 5000);
            }
            ring_head = aligned_size;
            return 0;
        }
        ring_head = aligned_head + aligned_size;
        return aligned_head;
    }
};

TransferManager::TransferManager() : impl_(std::make_unique<Impl>()) {}

TransferManager::~TransferManager() {
    shutdown();
}

Status TransferManager::initialize(
    ID3D12Device* device,
    SynchronizationManager* sync,
    std::uint64_t staging_ring_bytes,
    std::uint64_t readback_bytes) {
    shutdown();
    if (!device || !sync || !sync->is_initialized() || staging_ring_bytes < 65536 || readback_bytes < 65536) {
        return Status::InvalidArgument;
    }

    impl_->device = device;
    impl_->sync = sync;
    impl_->ring_capacity = align_up(staging_ring_bytes, 65536ULL);
    impl_->readback_capacity = align_up(readback_bytes, 65536ULL);

    // Create write-combined Upload Staging Ring
    D3D12_HEAP_PROPERTIES up_hp{};
    up_hp.Type = D3D12_HEAP_TYPE_UPLOAD;
    D3D12_RESOURCE_DESC up_rd{};
    up_rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    up_rd.Width = impl_->ring_capacity;
    up_rd.Height = 1;
    up_rd.DepthOrArraySize = 1;
    up_rd.MipLevels = 1;
    up_rd.SampleDesc.Count = 1;
    up_rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;

    if (FAILED(device->CreateCommittedResource(
            &up_hp,
            D3D12_HEAP_FLAG_NONE,
            &up_rd,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            nullptr,
            IID_PPV_ARGS(&impl_->upload_ring)))) {
        shutdown();
        return Status::OutOfMemory;
    }

    D3D12_RANGE zero_read{0, 0};
    void* mapped_ptr = nullptr;
    if (FAILED(impl_->upload_ring->Map(0, &zero_read, &mapped_ptr)) || !mapped_ptr) {
        shutdown();
        return Status::InternalError;
    }
    impl_->upload_mapped = static_cast<std::uint8_t*>(mapped_ptr);

    // Create Readback Staging Buffer
    D3D12_HEAP_PROPERTIES rb_hp{};
    rb_hp.Type = D3D12_HEAP_TYPE_READBACK;
    D3D12_RESOURCE_DESC rb_rd = up_rd;
    rb_rd.Width = impl_->readback_capacity;

    if (FAILED(device->CreateCommittedResource(
            &rb_hp,
            D3D12_HEAP_FLAG_NONE,
            &rb_rd,
            D3D12_RESOURCE_STATE_COPY_DEST,
            nullptr,
            IID_PPV_ARGS(&impl_->readback_buf)))) {
        shutdown();
        return Status::OutOfMemory;
    }

    void* rb_ptr = nullptr;
    if (FAILED(impl_->readback_buf->Map(0, nullptr, &rb_ptr)) || !rb_ptr) {
        shutdown();
        return Status::InternalError;
    }
    impl_->readback_mapped = static_cast<std::uint8_t*>(rb_ptr);

    // Create 16 Copy Queue command allocators & lists
    for (auto& slot : impl_->slots) {
        if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY, IID_PPV_ARGS(&slot.allocator)))) {
            shutdown();
            return Status::DeviceCreationFailed;
        }
        if (FAILED(device->CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_COPY,
                slot.allocator.Get(),
                nullptr,
                IID_PPV_ARGS(&slot.list)))) {
            shutdown();
            return Status::DeviceCreationFailed;
        }
        (void)slot.list->Close();
        slot.in_flight = {};
    }

    impl_->stats = {};
    impl_->stats.staging_ring_capacity_bytes = impl_->ring_capacity;
    impl_->stats.frame_budget_bytes = 16ULL * 1024ULL * 1024ULL;
    impl_->ring_head = 0;
    impl_->next_slot = 0;
    impl_->initialized = true;
    return Status::Ok;
}

void TransferManager::shutdown() noexcept {
    if (!impl_) return;
    if (impl_->initialized && impl_->sync && impl_->sync->is_initialized()) {
        (void)impl_->sync->wait_idle(3000);
    }

    for (auto& slot : impl_->slots) {
        slot.list.Reset();
        slot.allocator.Reset();
        slot.in_flight = {};
    }
    if (impl_->readback_buf && impl_->readback_mapped) {
        impl_->readback_buf->Unmap(0, nullptr);
        impl_->readback_mapped = nullptr;
    }
    impl_->readback_buf.Reset();

    if (impl_->upload_ring && impl_->upload_mapped) {
        impl_->upload_ring->Unmap(0, nullptr);
        impl_->upload_mapped = nullptr;
    }
    impl_->upload_ring.Reset();

    impl_->device = nullptr;
    impl_->sync = nullptr;
    impl_->initialized = false;
}

bool TransferManager::is_initialized() const noexcept {
    return impl_ && impl_->initialized;
}

void TransferManager::begin_frame(std::uint64_t pcie_budget_per_frame_bytes) noexcept {
    if (!impl_) return;
    std::lock_guard lock(impl_->mutex);
    impl_->stats.frame_bytes_uploaded = 0;
    impl_->stats.frame_budget_bytes = pcie_budget_per_frame_bytes;
}

std::uint64_t TransferManager::remaining_frame_budget() const noexcept {
    if (!impl_) return 0;
    std::lock_guard lock(impl_->mutex);
    if (impl_->stats.frame_bytes_uploaded >= impl_->stats.frame_budget_bytes) {
        return 0;
    }
    return impl_->stats.frame_budget_bytes - impl_->stats.frame_bytes_uploaded;
}

Status TransferManager::upload_buffer(
    ID3D12Resource* dst_resource,
    std::uint64_t dst_offset,
    const void* src_data,
    std::uint64_t byte_size,
    FencePoint& out_completion,
    bool enforce_frame_budget) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!dst_resource || !src_data || byte_size == 0) return Status::InvalidArgument;

    std::lock_guard lock(impl_->mutex);
    if (enforce_frame_budget && impl_->stats.frame_budget_bytes > 0) {
        if (impl_->stats.frame_bytes_uploaded + byte_size > impl_->stats.frame_budget_bytes) {
            return Status::OutOfMemory; // Signal caller to defer to next frame
        }
    }

    const auto* src_bytes = static_cast<const std::uint8_t*>(src_data);
    std::uint64_t remaining = byte_size;
    std::uint64_t cur_offset = 0;
    const std::uint64_t max_slice = std::min(kMaxChunkPerSubmit, impl_->ring_capacity / 2);

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    FencePoint last_fence{};

    while (remaining > 0) {
        const std::uint64_t slice = std::min(remaining, max_slice);
        Impl::Slot* slot = nullptr;
        const Status ast = impl_->acquire_slot(slot);
        if (ast != Status::Ok) return ast;

        const std::uint64_t ring_off = impl_->allocate_ring_space(slice);
        std::memcpy(impl_->upload_mapped + ring_off, src_bytes + cur_offset, static_cast<std::size_t>(slice));

        slot->list->CopyBufferRegion(dst_resource, dst_offset + cur_offset, impl_->upload_ring.Get(), ring_off, slice);
        if (FAILED(slot->list->Close())) {
            return Status::InternalError;
        }

        ID3D12CommandList* cmd_lists[] = {slot->list.Get()};
        copy_q->ExecuteCommandLists(1, cmd_lists);

        const Status sst = impl_->sync->signal(QueueType::Copy, last_fence);
        if (sst != Status::Ok) return sst;
        slot->in_flight = last_fence;

        impl_->stats.total_bytes_uploaded += slice;
        impl_->stats.frame_bytes_uploaded += slice;
        impl_->stats.total_copy_submissions += 1;

        cur_offset += slice;
        remaining -= slice;
    }

    out_completion = last_fence;
    return Status::Ok;
}

Status TransferManager::upload_buffer_dirty_aware(
    ID3D12Resource* dst_resource,
    std::uint64_t dst_offset,
    const void* src_data,
    std::uint64_t byte_size,
    std::vector<std::uint64_t>& inout_chunk_hashes,
    DirtyUploadResult& out_result,
    bool enforce_frame_budget) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!dst_resource || !src_data || byte_size == 0) return Status::InvalidArgument;

    out_result = {};
    const auto* src_bytes = static_cast<const std::uint8_t*>(src_data);
    const std::size_t num_chunks = static_cast<std::size_t>((byte_size + kDirtyChunkSize - 1) / kDirtyChunkSize);
    const bool first_upload = (inout_chunk_hashes.size() != num_chunks);
    if (first_upload) {
        inout_chunk_hashes.assign(num_chunks, 0);
    }

    // Identify and coalesce contiguous dirty 64-byte runs
    struct Span {
        std::uint64_t offset;
        std::uint64_t length;
    };
    std::vector<Span> dirty_spans;
    std::uint64_t total_dirty_bytes = 0;

    bool in_run = false;
    std::uint64_t run_start = 0;

    for (std::size_t i = 0; i < num_chunks; ++i) {
        const std::uint64_t off = static_cast<std::uint64_t>(i) * kDirtyChunkSize;
        const std::size_t len = static_cast<std::size_t>(std::min(kDirtyChunkSize, byte_size - off));
        const std::uint64_t h = fnv1a_64(src_bytes + off, len);
        const bool dirty = first_upload || (inout_chunk_hashes[i] != h);

        if (dirty) {
            inout_chunk_hashes[i] = h;
            total_dirty_bytes += len;
            if (!in_run) {
                in_run = true;
                run_start = off;
            }
        } else if (in_run) {
            dirty_spans.push_back(Span{run_start, off - run_start});
            in_run = false;
        }
    }
    if (in_run) {
        dirty_spans.push_back(Span{run_start, byte_size - run_start});
    }

    out_result.bytes_skipped = byte_size - total_dirty_bytes;

    if (dirty_spans.empty()) {
        std::lock_guard lock(impl_->mutex);
        impl_->stats.total_bytes_skipped_by_diff += out_result.bytes_skipped;
        return Status::Ok;
    }

    std::lock_guard lock(impl_->mutex);
    if (enforce_frame_budget && impl_->stats.frame_budget_bytes > 0) {
        if (impl_->stats.frame_bytes_uploaded + total_dirty_bytes > impl_->stats.frame_budget_bytes) {
            return Status::OutOfMemory;
        }
    }

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    const std::uint64_t max_slice = std::min(kMaxChunkPerSubmit, impl_->ring_capacity / 2);
    FencePoint last_fence{};

    Impl::Slot* slot = nullptr;
    const Status ast = impl_->acquire_slot(slot);
    if (ast != Status::Ok) return ast;
    std::uint64_t batch_bytes = 0;

    auto flush_slot = [&]() -> Status {
        if (batch_bytes == 0) return Status::Ok;
        if (FAILED(slot->list->Close())) return Status::InternalError;
        ID3D12CommandList* cmd_lists[] = {slot->list.Get()};
        copy_q->ExecuteCommandLists(1, cmd_lists);
        const Status sst = impl_->sync->signal(QueueType::Copy, last_fence);
        if (sst != Status::Ok) return sst;
        slot->in_flight = last_fence;
        impl_->stats.total_copy_submissions += 1;
        batch_bytes = 0;
        return Status::Ok;
    };

    for (const Span& sp : dirty_spans) {
        std::uint64_t rem = sp.length;
        std::uint64_t sub = 0;
        while (rem > 0) {
            const std::uint64_t piece = std::min(rem, max_slice);
            if (batch_bytes + piece > max_slice) {
                const Status fst = flush_slot();
                if (fst != Status::Ok) return fst;
                const Status nst = impl_->acquire_slot(slot);
                if (nst != Status::Ok) return nst;
            }
            const std::uint64_t ring_off = impl_->allocate_ring_space(piece);
            std::memcpy(impl_->upload_mapped + ring_off, src_bytes + sp.offset + sub, static_cast<std::size_t>(piece));
            slot->list->CopyBufferRegion(dst_resource, dst_offset + sp.offset + sub, impl_->upload_ring.Get(), ring_off, piece);
            batch_bytes += piece;
            out_result.bytes_uploaded += piece;
            out_result.copy_regions += 1;
            sub += piece;
            rem -= piece;
        }
    }

    const Status final_st = flush_slot();
    if (final_st != Status::Ok) return final_st;

    impl_->stats.total_bytes_uploaded += out_result.bytes_uploaded;
    impl_->stats.frame_bytes_uploaded += out_result.bytes_uploaded;
    impl_->stats.total_bytes_skipped_by_diff += out_result.bytes_skipped;
    out_result.completion = last_fence;
    return Status::Ok;
}

Status TransferManager::upload_buffer_simd_diff(
    ID3D12Resource* dst_resource,
    std::uint64_t dst_offset,
    const void* src_data,
    std::uint64_t byte_size,
    std::vector<std::uint8_t>& inout_shadow,
    DirtyUploadResult& out_result,
    std::uint64_t gap_coalesce_bytes,
    bool enforce_frame_budget) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!dst_resource || !src_data || byte_size == 0) return Status::InvalidArgument;

    out_result = {};
    const auto* src_bytes = static_cast<const std::uint8_t*>(src_data);
    std::vector<ByteSpan> dirty_spans;
    const bool first_upload = (inout_shadow.size() != static_cast<std::size_t>(byte_size));
    if (first_upload) {
        inout_shadow.assign(src_bytes, src_bytes + static_cast<std::size_t>(byte_size));
        dirty_spans.push_back(ByteSpan{0, byte_size});
    } else {
        dirty_spans = compute_dirty_spans_simd(inout_shadow.data(), src_bytes, byte_size, gap_coalesce_bytes);
        for (const ByteSpan& sp : dirty_spans) {
            std::memcpy(inout_shadow.data() + sp.offset, src_bytes + sp.offset, static_cast<std::size_t>(sp.length));
        }
    }

    std::uint64_t total_dirty_bytes = 0;
    for (const ByteSpan& sp : dirty_spans) {
        total_dirty_bytes += sp.length;
    }
    out_result.bytes_skipped = byte_size - total_dirty_bytes;

    if (dirty_spans.empty()) {
        std::lock_guard lock(impl_->mutex);
        impl_->stats.total_bytes_skipped_by_diff += out_result.bytes_skipped;
        return Status::Ok;
    }

    std::lock_guard lock(impl_->mutex);
    if (enforce_frame_budget && impl_->stats.frame_budget_bytes > 0) {
        if (impl_->stats.frame_bytes_uploaded + total_dirty_bytes > impl_->stats.frame_budget_bytes) {
            return Status::OutOfMemory;
        }
    }

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    const std::uint64_t max_slice = std::min(kMaxChunkPerSubmit, impl_->ring_capacity / 2);
    FencePoint last_fence{};

    Impl::Slot* slot = nullptr;
    const Status ast = impl_->acquire_slot(slot);
    if (ast != Status::Ok) return ast;
    std::uint64_t batch_bytes = 0;

    auto flush_slot = [&]() -> Status {
        if (batch_bytes == 0) return Status::Ok;
        if (FAILED(slot->list->Close())) return Status::InternalError;
        ID3D12CommandList* cmd_lists[] = {slot->list.Get()};
        copy_q->ExecuteCommandLists(1, cmd_lists);
        const Status sst = impl_->sync->signal(QueueType::Copy, last_fence);
        if (sst != Status::Ok) return sst;
        slot->in_flight = last_fence;
        impl_->stats.total_copy_submissions += 1;
        batch_bytes = 0;
        return Status::Ok;
    };

    for (const ByteSpan& sp : dirty_spans) {
        std::uint64_t rem = sp.length;
        std::uint64_t sub = 0;
        while (rem > 0) {
            const std::uint64_t piece = std::min(rem, max_slice);
            if (batch_bytes + piece > max_slice) {
                const Status fst = flush_slot();
                if (fst != Status::Ok) return fst;
                const Status nst = impl_->acquire_slot(slot);
                if (nst != Status::Ok) return nst;
            }
            const std::uint64_t ring_off = impl_->allocate_ring_space(piece);
            std::memcpy(impl_->upload_mapped + ring_off, src_bytes + sp.offset + sub, static_cast<std::size_t>(piece));
            slot->list->CopyBufferRegion(dst_resource, dst_offset + sp.offset + sub, impl_->upload_ring.Get(), ring_off, piece);
            batch_bytes += piece;
            out_result.bytes_uploaded += piece;
            out_result.copy_regions += 1;
            sub += piece;
            rem -= piece;
        }
    }

    const Status final_st = flush_slot();
    if (final_st != Status::Ok) return final_st;

    impl_->stats.total_bytes_uploaded += out_result.bytes_uploaded;
    impl_->stats.frame_bytes_uploaded += out_result.bytes_uploaded;
    impl_->stats.total_bytes_skipped_by_diff += out_result.bytes_skipped;
    out_result.completion = last_fence;
    return Status::Ok;
}

Status TransferManager::readback_buffer(
    ID3D12Resource* src_resource,
    std::uint64_t src_offset,
    void* dst_data,
    std::uint64_t byte_size) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!src_resource || !dst_data || byte_size == 0) return Status::InvalidArgument;

    std::lock_guard lock(impl_->mutex);
    auto* dst_bytes = static_cast<std::uint8_t*>(dst_data);
    std::uint64_t remaining = byte_size;
    std::uint64_t cur_offset = 0;
    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);

    while (remaining > 0) {
        const std::uint64_t slice = std::min(remaining, impl_->readback_capacity);
        Impl::Slot* slot = nullptr;
        const Status ast = impl_->acquire_slot(slot);
        if (ast != Status::Ok) return ast;

        slot->list->CopyBufferRegion(impl_->readback_buf.Get(), 0, src_resource, src_offset + cur_offset, slice);
        if (FAILED(slot->list->Close())) return Status::InternalError;

        ID3D12CommandList* cmd_lists[] = {slot->list.Get()};
        copy_q->ExecuteCommandLists(1, cmd_lists);

        FencePoint pt{};
        const Status sst = impl_->sync->signal(QueueType::Copy, pt);
        if (sst != Status::Ok) return sst;
        slot->in_flight = pt;

        const Status wst = impl_->sync->cpu_wait(pt, 5000);
        if (wst != Status::Ok) return wst;

        std::memcpy(dst_bytes + cur_offset, impl_->readback_mapped, static_cast<std::size_t>(slice));
        impl_->stats.total_bytes_readback += slice;
        impl_->stats.total_copy_submissions += 1;

        cur_offset += slice;
        remaining -= slice;
    }

    return Status::Ok;
}

Status TransferManager::upload_texture_2d(
    ID3D12Resource* dst_texture,
    std::uint32_t subresource_index,
    const void* src_pixels,
    std::uint64_t src_row_pitch,
    FencePoint& out_completion,
    bool enforce_frame_budget) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!dst_texture || !src_pixels || src_row_pitch == 0) return Status::InvalidArgument;

    const D3D12_RESOURCE_DESC rd = dst_texture->GetDesc();
    if (rd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || subresource_index >= rd.MipLevels) {
        return Status::InvalidArgument;
    }

    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    UINT num_rows = 0;
    UINT64 row_size_bytes = 0;
    UINT64 total_bytes = 0;
    impl_->device->GetCopyableFootprints(
        &rd,
        subresource_index,
        1,
        0,
        &footprint,
        &num_rows,
        &row_size_bytes,
        &total_bytes);

    if (total_bytes == 0 || total_bytes > impl_->ring_capacity) {
        return Status::OutOfMemory;
    }

    std::lock_guard lock(impl_->mutex);
    if (enforce_frame_budget && impl_->stats.frame_budget_bytes > 0) {
        if (impl_->stats.frame_bytes_uploaded + total_bytes > impl_->stats.frame_budget_bytes) {
            return Status::OutOfMemory;
        }
    }

    Impl::Slot* slot = nullptr;
    const Status ast = impl_->acquire_slot(slot);
    if (ast != Status::Ok) return ast;

    const std::uint64_t ring_off = impl_->allocate_ring_space(total_bytes, D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT);
    const auto* src_bytes = static_cast<const std::uint8_t*>(src_pixels);
    std::uint8_t* dst_stage = impl_->upload_mapped + ring_off;
    const std::size_t copy_row = static_cast<std::size_t>(std::min<std::uint64_t>(row_size_bytes, src_row_pitch));

    for (UINT row = 0; row < num_rows; ++row) {
        std::memcpy(
            dst_stage + static_cast<std::uint64_t>(row) * footprint.Footprint.RowPitch,
            src_bytes + static_cast<std::uint64_t>(row) * src_row_pitch,
            copy_row);
    }

    footprint.Offset = ring_off;

    D3D12_TEXTURE_COPY_LOCATION dst_loc{};
    dst_loc.pResource = dst_texture;
    dst_loc.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    dst_loc.SubresourceIndex = subresource_index;

    D3D12_TEXTURE_COPY_LOCATION src_loc{};
    src_loc.pResource = impl_->upload_ring.Get();
    src_loc.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    src_loc.PlacedFootprint = footprint;

    slot->list->CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, nullptr);
    if (FAILED(slot->list->Close())) {
        return Status::InternalError;
    }

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    ID3D12CommandList* cmd_lists[] = {slot->list.Get()};
    copy_q->ExecuteCommandLists(1, cmd_lists);

    FencePoint pt{};
    const Status sst = impl_->sync->signal(QueueType::Copy, pt);
    if (sst != Status::Ok) return sst;
    slot->in_flight = pt;

    impl_->stats.total_bytes_uploaded += total_bytes;
    impl_->stats.frame_bytes_uploaded += total_bytes;
    impl_->stats.total_copy_submissions += 1;

    out_completion = pt;
    return Status::Ok;
}

Status TransferManager::readback_texture_2d(
    ID3D12Resource* src_texture,
    std::uint32_t subresource_index,
    void* dst_pixels,
    std::uint64_t dst_row_pitch) {
    if (!is_initialized()) return Status::NotInitialized;
    if (!src_texture || !dst_pixels || dst_row_pitch == 0) return Status::InvalidArgument;

    const D3D12_RESOURCE_DESC rd = src_texture->GetDesc();
    if (rd.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || subresource_index >= rd.MipLevels) {
        return Status::InvalidArgument;
    }

    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    UINT num_rows = 0;
    UINT64 row_size_bytes = 0;
    UINT64 total_bytes = 0;
    impl_->device->GetCopyableFootprints(
        &rd,
        subresource_index,
        1,
        0,
        &footprint,
        &num_rows,
        &row_size_bytes,
        &total_bytes);

    if (total_bytes == 0 || total_bytes > impl_->readback_capacity) {
        return Status::OutOfMemory;
    }

    std::lock_guard lock(impl_->mutex);
    Impl::Slot* slot = nullptr;
    const Status ast = impl_->acquire_slot(slot);
    if (ast != Status::Ok) return ast;

    footprint.Offset = 0;

    D3D12_TEXTURE_COPY_LOCATION dst_loc{};
    dst_loc.pResource = impl_->readback_buf.Get();
    dst_loc.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    dst_loc.PlacedFootprint = footprint;

    D3D12_TEXTURE_COPY_LOCATION src_loc{};
    src_loc.pResource = src_texture;
    src_loc.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    src_loc.SubresourceIndex = subresource_index;

    slot->list->CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, nullptr);
    if (FAILED(slot->list->Close())) {
        return Status::InternalError;
    }

    ID3D12CommandQueue* copy_q = impl_->sync->native_queue(QueueType::Copy);
    ID3D12CommandList* cmd_lists[] = {slot->list.Get()};
    copy_q->ExecuteCommandLists(1, cmd_lists);

    FencePoint pt{};
    const Status sst = impl_->sync->signal(QueueType::Copy, pt);
    if (sst != Status::Ok) return sst;
    slot->in_flight = pt;

    const Status wst = impl_->sync->cpu_wait(pt, 5000);
    if (wst != Status::Ok) return wst;

    auto* dst_bytes = static_cast<std::uint8_t*>(dst_pixels);
    const std::size_t copy_row = static_cast<std::size_t>(std::min<std::uint64_t>(row_size_bytes, dst_row_pitch));
    for (UINT row = 0; row < num_rows; ++row) {
        std::memcpy(
            dst_bytes + static_cast<std::uint64_t>(row) * dst_row_pitch,
            impl_->readback_mapped + static_cast<std::uint64_t>(row) * footprint.Footprint.RowPitch,
            copy_row);
    }

    impl_->stats.total_bytes_readback += total_bytes;
    impl_->stats.total_copy_submissions += 1;
    return Status::Ok;
}

TransferStats TransferManager::stats() const noexcept {
    if (!impl_) return {};
    std::lock_guard lock(impl_->mutex);
    return impl_->stats;
}

} // namespace xuma
