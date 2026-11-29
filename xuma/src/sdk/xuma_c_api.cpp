#include "xuma/xuma_c.h"
#include "xuma/xuma_core.hpp"

#include <algorithm>
#include <cstring>
#include <memory>

struct XumaContextHandle {
    xuma::XumaContext ctx;
};

extern "C" {

uint32_t xuma_create(const XumaInitDesc* desc, XumaContextHandle** out_ctx) {
    if (!out_ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    *out_ctx = nullptr;

    xuma::ContextConfig cfg{};
    if (desc) {
        cfg.adapter_preference = desc->prefer_warp ? xuma::AdapterPreference::SoftwareWarp : xuma::AdapterPreference::HighPerformance;
        cfg.enable_d3d12_debug_layer = desc->enable_debug_layer != 0;
        cfg.request_vram_reservation = desc->request_vram_reservation != 0;
        if (desc->reservation_fraction > 0.0) {
            cfg.reservation_fraction = desc->reservation_fraction;
        }
        if (desc->adapter_filter_utf8 && desc->adapter_filter_utf8[0] != '\0') {
            cfg.adapter_name_filter = desc->adapter_filter_utf8;
        }
    }

    auto handle = std::make_unique<XumaContextHandle>();
    const xuma::Status st = handle->ctx.initialize(cfg);
    if (st != xuma::Status::Ok) {
        return static_cast<uint32_t>(st);
    }

    *out_ctx = handle.release();
    return static_cast<uint32_t>(xuma::Status::Ok);
}

uint32_t xuma_attach_d3d12(
    void* d3d12_device,
    void* dxgi_adapter,
    void* direct_queue,
    const XumaInitDesc* desc,
    XumaContextHandle** out_ctx) {
    if (!d3d12_device || !out_ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    *out_ctx = nullptr;

    xuma::ContextConfig cfg{};
    cfg.external_d3d12_device = d3d12_device;
    cfg.external_dxgi_adapter = dxgi_adapter;
    cfg.external_direct_queue = direct_queue;
    if (desc) {
        cfg.request_vram_reservation = desc->request_vram_reservation != 0;
        if (desc->reservation_fraction > 0.0) {
            cfg.reservation_fraction = desc->reservation_fraction;
        }
    }

    auto handle = std::make_unique<XumaContextHandle>();
    const xuma::Status st = handle->ctx.initialize(cfg);
    if (st != xuma::Status::Ok) {
        return static_cast<uint32_t>(st);
    }

    *out_ctx = handle.release();
    return static_cast<uint32_t>(xuma::Status::Ok);
}

void xuma_destroy(XumaContextHandle* ctx) {
    delete ctx;
}

uint32_t xuma_get_hardware_info(const XumaContextHandle* ctx, XumaHardwareInfoC* out_info) {
    if (!ctx || !out_info) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    std::memset(out_info, 0, sizeof(*out_info));
    const auto& caps = ctx->ctx.capabilities();
    const std::size_t copy_len = std::min(caps.name.size(), sizeof(out_info->adapter_name) - 1);
    std::memcpy(out_info->adapter_name, caps.name.data(), copy_len);
    out_info->adapter_name[copy_len] = '\0';
    out_info->vendor_id = caps.vendor_id;
    out_info->device_id = caps.device_id;
    out_info->dedicated_vram_bytes = caps.dedicated_vram_bytes;
    out_info->shared_sys_bytes = caps.shared_sys_bytes;
    out_info->is_uma = caps.is_uma ? 1u : 0u;
    out_info->gpu_upload_heap_supported = caps.gpu_upload_heap_supported ? 1u : 0u;
    out_info->tiled_resources_tier = caps.tiled_resources_tier;
    out_info->raytracing_tier = caps.raytracing_tier;
    out_info->mesh_shader_tier = caps.mesh_shader_tier;
    out_info->hardware_profile = static_cast<uint32_t>(ctx->ctx.active_policy().profile);
    return static_cast<uint32_t>(xuma::Status::Ok);
}

uint32_t xuma_begin_frame(XumaContextHandle* ctx, XumaTelemetryC* out_telemetry) {
    if (!ctx || !out_telemetry) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    xuma::MemoryTelemetrySnapshot snap{};
    const xuma::Status st = ctx->ctx.begin_frame(snap);
    if (st != xuma::Status::Ok) {
        return static_cast<uint32_t>(st);
    }
    std::memset(out_telemetry, 0, sizeof(*out_telemetry));
    out_telemetry->frame_index = snap.frame_index;
    out_telemetry->vram_local_budget_bytes = snap.vram_local.budget_bytes;
    out_telemetry->vram_local_usage_bytes = snap.vram_local.current_usage_bytes;
    out_telemetry->vram_non_local_budget_bytes = snap.vram_non_local.budget_bytes;
    out_telemetry->vram_non_local_usage_bytes = snap.vram_non_local.current_usage_bytes;
    out_telemetry->sys_total_phys_bytes = snap.system.total_physical_bytes;
    out_telemetry->sys_avail_commit_bytes = snap.system.available_commit_bytes;
    out_telemetry->proc_private_commit_bytes = snap.system.process_private_commit_bytes;
    out_telemetry->vram_pressure = static_cast<uint32_t>(snap.vram_pressure);
    out_telemetry->commit_pressure = static_cast<uint32_t>(snap.commit_pressure);
    out_telemetry->overall_pressure = static_cast<uint32_t>(snap.overall_pressure);
    out_telemetry->budget_changed = snap.budget_change_signaled ? 1u : 0u;
    return static_cast<uint32_t>(xuma::Status::Ok);
}

uint32_t xuma_end_frame(XumaContextHandle* ctx, uint64_t override_soft_vram_bytes, XumaResidencyReportC* out_report) {
    if (!ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    const xuma::ResidencyPassReport rep = ctx->ctx.end_frame(override_soft_vram_bytes);
    if (out_report) {
        out_report->demoted_resources = rep.demoted_resources;
        out_report->bytes_demoted_from_vram = rep.bytes_demoted_from_vram;
        out_report->trimmed_empty_pools = rep.trimmed_empty_pools;
        out_report->logical_total_bytes = rep.logical_total_bytes;
        out_report->resident_vram_bytes = rep.resident_vram_bytes;
        out_report->cold_ram_backing_bytes = rep.cold_ram_backing_bytes;
    }
    return static_cast<uint32_t>(xuma::Status::Ok);
}

uint32_t xuma_get_policy(const XumaContextHandle* ctx, XumaPolicyC* out_policy) {
    if (!ctx || !out_policy) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    const auto& pol = ctx->ctx.active_policy();
    out_policy->hardware_profile = static_cast<uint32_t>(pol.profile);
    out_policy->vram_soft_limit_bytes = pol.vram_soft_limit_bytes;
    out_policy->vram_hard_limit_bytes = pol.vram_hard_limit_bytes;
    out_policy->ram_backing_limit_bytes = pol.ram_backing_limit_bytes;
    out_policy->staging_ring_bytes = pol.staging_ring_bytes;
    out_policy->pcie_budget_per_frame_bytes = pol.pcie_budget_per_frame_bytes;
    out_policy->eviction_grace_frames = pol.eviction_grace_frames;
    out_policy->prefer_gpu_upload_rebar = pol.prefer_gpu_upload_rebar ? 1u : 0u;
    out_policy->enable_tiled_64k_streaming = pol.enable_tiled_64k_streaming ? 1u : 0u;
    return static_cast<uint32_t>(xuma::Status::Ok);
}

uint32_t xuma_create_buffer(XumaContextHandle* ctx, const XumaBufferDescC* desc, XumaResourceHandleC* out_handle) {
    if (!ctx || !desc || !out_handle) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    xuma::BufferDesc bd{};
    bd.debug_name = desc->debug_name_utf8 ? desc->debug_name_utf8 : "";
    bd.size_bytes = desc->size_bytes;
    bd.priority = static_cast<xuma::ResourcePriority>(std::min<uint32_t>(desc->priority, 5u));
    bd.preserve_on_evict = desc->preserve_on_evict != 0;
    return static_cast<uint32_t>(ctx->ctx.resource_manager().create_buffer(bd, *out_handle));
}

uint32_t xuma_create_texture_2d(XumaContextHandle* ctx, const XumaTexture2DDescC* desc, XumaResourceHandleC* out_handle) {
    if (!ctx || !desc || !out_handle) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    xuma::Texture2DDesc td{};
    td.debug_name = desc->debug_name_utf8 ? desc->debug_name_utf8 : "";
    td.width = desc->width;
    td.height = desc->height;
    td.mip_levels = desc->mip_levels > 0 ? desc->mip_levels : 1;
    td.dxgi_format = desc->dxgi_format > 0 ? desc->dxgi_format : 28u;
    td.priority = static_cast<xuma::ResourcePriority>(std::min<uint32_t>(desc->priority, 5u));
    td.preserve_on_evict = desc->preserve_on_evict != 0;
    return static_cast<uint32_t>(ctx->ctx.resource_manager().create_texture_2d(td, *out_handle));
}

uint32_t xuma_create_tiled_buffer(
    XumaContextHandle* ctx,
    const char* debug_name_utf8,
    uint64_t virtual_size_bytes,
    uint32_t priority,
    XumaResourceHandleC* out_handle) {
    if (!ctx || !out_handle) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    xuma::TiledBufferDesc td{};
    td.debug_name = debug_name_utf8 ? debug_name_utf8 : "";
    td.virtual_size_bytes = virtual_size_bytes;
    td.priority = static_cast<xuma::ResourcePriority>(std::min<uint32_t>(priority, 5u));
    return static_cast<uint32_t>(ctx->ctx.resource_manager().create_tiled_buffer(td, *out_handle));
}

void xuma_destroy_resource(XumaContextHandle* ctx, XumaResourceHandleC handle) {
    if (ctx) {
        ctx->ctx.resource_manager().destroy(handle);
    }
}

void* xuma_get_native_d3d12_resource(const XumaContextHandle* ctx, XumaResourceHandleC handle) {
    if (!ctx) return nullptr;
    return ctx->ctx.resource_manager().native_resource(handle);
}

uint32_t xuma_update_buffer(
    XumaContextHandle* ctx,
    XumaResourceHandleC handle,
    const void* data,
    uint64_t byte_size,
    uint64_t* out_bytes_uploaded,
    uint64_t* out_bytes_skipped) {
    if (!ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    xuma::DirtyUploadResult res{};
    const xuma::Status st = ctx->ctx.resource_manager().update_buffer_data(handle, data, byte_size, &res);
    if (out_bytes_uploaded) *out_bytes_uploaded = res.bytes_uploaded;
    if (out_bytes_skipped) *out_bytes_skipped = res.bytes_skipped;
    return static_cast<uint32_t>(st);
}

uint32_t xuma_readback_buffer(XumaContextHandle* ctx, XumaResourceHandleC handle, void* out_data, uint64_t byte_size) {
    if (!ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    return static_cast<uint32_t>(ctx->ctx.resource_manager().readback_buffer_data(handle, out_data, byte_size));
}

uint32_t xuma_update_texture_2d(
    XumaContextHandle* ctx,
    XumaResourceHandleC handle,
    uint32_t subresource_index,
    const void* src_pixels,
    uint64_t src_row_pitch) {
    if (!ctx) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(
        ctx->ctx.resource_manager().update_texture_2d(handle, subresource_index, src_pixels, src_row_pitch, nullptr));
}

uint32_t xuma_readback_texture_2d(
    XumaContextHandle* ctx,
    XumaResourceHandleC handle,
    uint32_t subresource_index,
    void* dst_pixels,
    uint64_t dst_row_pitch) {
    if (!ctx) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(
        ctx->ctx.resource_manager().readback_texture_2d(handle, subresource_index, dst_pixels, dst_row_pitch));
}

uint32_t xuma_map_tiles(XumaContextHandle* ctx, XumaResourceHandleC handle, uint32_t start_tile, uint32_t tile_count) {
    if (!ctx) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(ctx->ctx.resource_manager().map_tiles(handle, start_tile, tile_count));
}

uint32_t xuma_unmap_tiles(XumaContextHandle* ctx, XumaResourceHandleC handle, uint32_t start_tile, uint32_t tile_count) {
    if (!ctx) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(ctx->ctx.resource_manager().unmap_tiles(handle, start_tile, tile_count));
}

uint32_t xuma_demote_to_ram(XumaContextHandle* ctx, XumaResourceHandleC handle) {
    if (!ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    return static_cast<uint32_t>(ctx->ctx.resource_manager().demote_to_ram(handle));
}

uint32_t xuma_ensure_resident(XumaContextHandle* ctx, XumaResourceHandleC handle) {
    if (!ctx) {
        return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    }
    return static_cast<uint32_t>(ctx->ctx.resource_manager().ensure_resident(handle, ctx->ctx.current_frame(), nullptr));
}

uint32_t xuma_prefetch_async(XumaContextHandle* ctx, XumaResourceHandleC handle) {
    if (!ctx) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(ctx->ctx.resource_manager().prefetch_async(handle, ctx->ctx.current_frame()));
}

void xuma_wait_prefetch_idle(XumaContextHandle* ctx) {
    if (ctx) {
        ctx->ctx.resource_manager().wait_prefetch_idle();
    }
}

uint32_t xuma_export_trace_json(const XumaContextHandle* ctx, const char* file_path_utf8) {
    if (!ctx || !file_path_utf8) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(ctx->ctx.profiler().export_json(file_path_utf8, ctx->ctx.capabilities()));
}

uint32_t xuma_export_trace_csv(const XumaContextHandle* ctx, const char* file_path_utf8) {
    if (!ctx || !file_path_utf8) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(ctx->ctx.profiler().export_csv(file_path_utf8));
}

uint32_t xuma_export_chrome_trace(const XumaContextHandle* ctx, const char* file_path_utf8) {
    if (!ctx || !file_path_utf8) return static_cast<uint32_t>(xuma::Status::InvalidArgument);
    return static_cast<uint32_t>(ctx->ctx.profiler().export_chrome_trace(file_path_utf8));
}

uint32_t xuma_can_admit_upload(const XumaContextHandle* ctx) {
    if (!ctx) return 0u;
    return ctx->ctx.commit_admission().allow_speculative_upload ? 1u : 0u;
}

uint32_t xuma_can_grow_staging(const XumaContextHandle* ctx) {
    if (!ctx) return 0u;
    return ctx->ctx.commit_admission().allow_staging_growth ? 1u : 0u;
}

void xuma_note_oom(XumaContextHandle* ctx) {
    if (ctx) {
        ctx->ctx.note_allocation_oom();
    }
}

} // extern "C"
