#pragma once

/*
 * XUMA Stable C ABI (xuma_c.h)
 * Enables clean integration from C, C++20, Rust (e.g., XCL), C#, or game engines
 * without exposing C++ ABI internals.
 */

#include <stdint.h>

#if defined(_WIN32) && defined(XUMA_BUILD_DLL)
#define XUMA_API __declspec(dllexport)
#elif defined(_WIN32) && defined(XUMA_USE_DLL)
#define XUMA_API __declspec(dllimport)
#else
#define XUMA_API
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef struct XumaContextHandle XumaContextHandle;
typedef uint64_t XumaResourceHandleC;

typedef struct XumaInitDesc {
    uint32_t prefer_warp;
    uint32_t enable_debug_layer;
    uint32_t request_vram_reservation;
    double reservation_fraction;
    const char* adapter_filter_utf8; /* optional, NULL for auto */
} XumaInitDesc;

typedef struct XumaHardwareInfoC {
    char adapter_name[128];
    uint32_t vendor_id;
    uint32_t device_id;
    uint64_t dedicated_vram_bytes;
    uint64_t shared_sys_bytes;
    uint32_t is_uma;
    uint32_t gpu_upload_heap_supported;
    uint32_t tiled_resources_tier;
    uint32_t raytracing_tier;
    uint32_t mesh_shader_tier;
    uint32_t hardware_profile;
} XumaHardwareInfoC;

typedef struct XumaTelemetryC {
    uint64_t frame_index;
    uint64_t vram_local_budget_bytes;
    uint64_t vram_local_usage_bytes;
    uint64_t vram_non_local_budget_bytes;
    uint64_t vram_non_local_usage_bytes;
    uint64_t sys_total_phys_bytes;
    uint64_t sys_avail_commit_bytes;
    uint64_t proc_private_commit_bytes;
    uint32_t vram_pressure;
    uint32_t commit_pressure;
    uint32_t overall_pressure;
    uint32_t budget_changed;
} XumaTelemetryC;

typedef struct XumaPolicyC {
    uint32_t hardware_profile;
    uint64_t vram_soft_limit_bytes;
    uint64_t vram_hard_limit_bytes;
    uint64_t ram_backing_limit_bytes;
    uint64_t staging_ring_bytes;
    uint64_t pcie_budget_per_frame_bytes;
    uint32_t eviction_grace_frames;
    uint32_t prefer_gpu_upload_rebar;
    uint32_t enable_tiled_64k_streaming;
} XumaPolicyC;

typedef struct XumaBufferDescC {
    const char* debug_name_utf8;
    uint64_t size_bytes;
    uint32_t priority;          /* 0=Pinned .. 5=Evictable */
    uint32_t preserve_on_evict; /* 1=backup to cold RAM, 0=discard */
} XumaBufferDescC;

typedef struct XumaTexture2DDescC {
    const char* debug_name_utf8;
    uint32_t width;
    uint32_t height;
    uint16_t mip_levels;
    uint32_t dxgi_format;       /* e.g. 28 = DXGI_FORMAT_R8G8B8A8_UNORM */
    uint32_t priority;          /* 0=Pinned .. 5=Evictable */
    uint32_t preserve_on_evict; /* 1=backup to cold RAM, 0=discard */
} XumaTexture2DDescC;

typedef struct XumaResidencyReportC {
    uint32_t demoted_resources;
    uint64_t bytes_demoted_from_vram;
    uint32_t trimmed_empty_pools;
    uint64_t logical_total_bytes;
    uint64_t resident_vram_bytes;
    uint64_t cold_ram_backing_bytes;
} XumaResidencyReportC;

XUMA_API uint32_t xuma_create(const XumaInitDesc* desc, XumaContextHandle** out_ctx);
XUMA_API uint32_t xuma_attach_d3d12(
    void* d3d12_device,
    void* dxgi_adapter,
    void* direct_queue,
    const XumaInitDesc* desc,
    XumaContextHandle** out_ctx);
XUMA_API void xuma_destroy(XumaContextHandle* ctx);
XUMA_API uint32_t xuma_get_hardware_info(const XumaContextHandle* ctx, XumaHardwareInfoC* out_info);
XUMA_API uint32_t xuma_begin_frame(XumaContextHandle* ctx, XumaTelemetryC* out_telemetry);
XUMA_API uint32_t xuma_end_frame(XumaContextHandle* ctx, uint64_t override_soft_vram_bytes, XumaResidencyReportC* out_report);
XUMA_API uint32_t xuma_get_policy(const XumaContextHandle* ctx, XumaPolicyC* out_policy);

/* Resource Management C ABI */
XUMA_API uint32_t xuma_create_buffer(XumaContextHandle* ctx, const XumaBufferDescC* desc, XumaResourceHandleC* out_handle);
XUMA_API uint32_t xuma_create_texture_2d(XumaContextHandle* ctx, const XumaTexture2DDescC* desc, XumaResourceHandleC* out_handle);
XUMA_API uint32_t xuma_create_tiled_buffer(XumaContextHandle* ctx, const char* debug_name_utf8, uint64_t virtual_size_bytes, uint32_t priority, XumaResourceHandleC* out_handle);
XUMA_API void xuma_destroy_resource(XumaContextHandle* ctx, XumaResourceHandleC handle);
XUMA_API void* xuma_get_native_d3d12_resource(const XumaContextHandle* ctx, XumaResourceHandleC handle);

XUMA_API uint32_t xuma_update_buffer(
    XumaContextHandle* ctx,
    XumaResourceHandleC handle,
    const void* data,
    uint64_t byte_size,
    uint64_t* out_bytes_uploaded,
    uint64_t* out_bytes_skipped);
XUMA_API uint32_t xuma_readback_buffer(XumaContextHandle* ctx, XumaResourceHandleC handle, void* out_data, uint64_t byte_size);

XUMA_API uint32_t xuma_update_texture_2d(
    XumaContextHandle* ctx,
    XumaResourceHandleC handle,
    uint32_t subresource_index,
    const void* src_pixels,
    uint64_t src_row_pitch);
XUMA_API uint32_t xuma_readback_texture_2d(
    XumaContextHandle* ctx,
    XumaResourceHandleC handle,
    uint32_t subresource_index,
    void* dst_pixels,
    uint64_t dst_row_pitch);

XUMA_API uint32_t xuma_map_tiles(XumaContextHandle* ctx, XumaResourceHandleC handle, uint32_t start_tile, uint32_t tile_count);
XUMA_API uint32_t xuma_unmap_tiles(XumaContextHandle* ctx, XumaResourceHandleC handle, uint32_t start_tile, uint32_t tile_count);

XUMA_API uint32_t xuma_demote_to_ram(XumaContextHandle* ctx, XumaResourceHandleC handle);
XUMA_API uint32_t xuma_ensure_resident(XumaContextHandle* ctx, XumaResourceHandleC handle);
XUMA_API uint32_t xuma_prefetch_async(XumaContextHandle* ctx, XumaResourceHandleC handle);
XUMA_API void xuma_wait_prefetch_idle(XumaContextHandle* ctx);

/* Telemetry Trace Export C ABI */
XUMA_API uint32_t xuma_export_trace_json(const XumaContextHandle* ctx, const char* file_path_utf8);
XUMA_API uint32_t xuma_export_trace_csv(const XumaContextHandle* ctx, const char* file_path_utf8);
XUMA_API uint32_t xuma_export_chrome_trace(const XumaContextHandle* ctx, const char* file_path_utf8);

/* Schmitt-Trigger Commit Admission & OOM Backoff C ABI (Stage 8) */
XUMA_API uint32_t xuma_can_admit_upload(const XumaContextHandle* ctx);
XUMA_API uint32_t xuma_can_grow_staging(const XumaContextHandle* ctx);
XUMA_API void xuma_note_oom(XumaContextHandle* ctx);

#ifdef __cplusplus
}
#endif
