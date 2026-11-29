#pragma once

#include "xuma/xuma_resource_manager.hpp"
#include "xuma/xuma_transfer_manager.hpp"
#include "xuma/xuma_types.hpp"

#include <cstdint>
#include <memory>
#include <string>
#include <vector>

namespace xuma {

struct FrameProfileSample {
    std::uint64_t frame_index = 0;
    std::uint64_t timestamp_us = 0;
    double frame_cpu_ms = 0.0;

    std::uint64_t dxgi_vram_usage_bytes = 0;
    std::uint64_t dxgi_vram_budget_bytes = 0;
    std::uint64_t sys_avail_commit_bytes = 0;

    std::uint64_t logical_bytes = 0;
    std::uint64_t resident_vram_bytes = 0;
    std::uint64_t cold_ram_bytes = 0;
    std::uint64_t tiled_virtual_bytes = 0;
    std::uint64_t tiled_mapped_vram_bytes = 0;

    std::uint64_t pcie_uploaded_frame_bytes = 0;
    std::uint64_t pcie_uploaded_total_bytes = 0;
    std::uint64_t pcie_skipped_total_bytes = 0;

    std::uint32_t demoted_this_frame = 0;
    std::uint64_t total_demotions = 0;
    std::uint64_t total_promotions = 0;
    MemoryPressure overall_pressure = MemoryPressure::Normal;
};

/// Real-time frame telemetry ring recorder and multi-format trace exporter
/// (JSON, CSV, and Chrome Trace Event Format for chrome://tracing & Perfetto).
class XumaProfiler {
public:
    explicit XumaProfiler(std::size_t max_samples = 4096);
    ~XumaProfiler();

    XumaProfiler(const XumaProfiler&) = delete;
    XumaProfiler& operator=(const XumaProfiler&) = delete;

    void set_enabled(bool enabled) noexcept;
    bool is_enabled() const noexcept;

    void clear();
    void record(const FrameProfileSample& sample);

    std::vector<FrameProfileSample> snapshot() const;
    std::size_t sample_count() const noexcept;

    Status export_json(const std::string& file_path, const AdapterCapabilities& caps) const;
    Status export_csv(const std::string& file_path) const;
    Status export_chrome_trace(const std::string& file_path) const;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace xuma
