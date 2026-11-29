#include "xuma/xuma_profiler.hpp"

#include <atomic>
#include <fstream>
#include <iomanip>
#include <mutex>
#include <sstream>

namespace xuma {

namespace {

constexpr double kMiB = 1024.0 * 1024.0;

std::string json_escape(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default: out.push_back(c); break;
        }
    }
    return out;
}

} // namespace

struct XumaProfiler::Impl {
    std::size_t max_samples = 4096;
    std::atomic<bool> enabled{true};
    mutable std::mutex mutex;
    std::vector<FrameProfileSample> ring;
    std::size_t write_cursor = 0;
    bool wrapped = false;
};

XumaProfiler::XumaProfiler(std::size_t max_samples) : impl_(std::make_unique<Impl>()) {
    impl_->max_samples = max_samples > 0 ? max_samples : 1024;
    impl_->ring.reserve(impl_->max_samples);
}

XumaProfiler::~XumaProfiler() = default;

void XumaProfiler::set_enabled(bool enabled) noexcept {
    if (impl_) {
        impl_->enabled.store(enabled, std::memory_order_relaxed);
    }
}

bool XumaProfiler::is_enabled() const noexcept {
    return impl_ && impl_->enabled.load(std::memory_order_relaxed);
}

void XumaProfiler::clear() {
    if (!impl_) return;
    std::lock_guard lock(impl_->mutex);
    impl_->ring.clear();
    impl_->write_cursor = 0;
    impl_->wrapped = false;
}

void XumaProfiler::record(const FrameProfileSample& sample) {
    if (!is_enabled()) return;
    std::lock_guard lock(impl_->mutex);
    if (impl_->ring.size() < impl_->max_samples) {
        impl_->ring.push_back(sample);
        impl_->write_cursor = impl_->ring.size() % impl_->max_samples;
        if (impl_->ring.size() == impl_->max_samples) {
            impl_->wrapped = true;
        }
    } else {
        impl_->ring[impl_->write_cursor] = sample;
        impl_->write_cursor = (impl_->write_cursor + 1) % impl_->max_samples;
        impl_->wrapped = true;
    }
}

std::vector<FrameProfileSample> XumaProfiler::snapshot() const {
    if (!impl_) return {};
    std::lock_guard lock(impl_->mutex);
    if (!impl_->wrapped) {
        return impl_->ring;
    }
    std::vector<FrameProfileSample> ordered;
    ordered.reserve(impl_->ring.size());
    for (std::size_t i = 0; i < impl_->ring.size(); ++i) {
        ordered.push_back(impl_->ring[(impl_->write_cursor + i) % impl_->ring.size()]);
    }
    return ordered;
}

std::size_t XumaProfiler::sample_count() const noexcept {
    if (!impl_) return 0;
    std::lock_guard lock(impl_->mutex);
    return impl_->ring.size();
}

Status XumaProfiler::export_json(const std::string& file_path, const AdapterCapabilities& caps) const {
    if (file_path.empty()) return Status::InvalidArgument;
    std::ofstream ofs(file_path, std::ios::out | std::ios::trunc);
    if (!ofs.is_open()) return Status::InternalError;

    const auto rows = snapshot();
    ofs << std::fixed << std::setprecision(3);
    ofs << "{\n";
    ofs << "  \"schema\": \"xuma.telemetry.v1\",\n";
    ofs << "  \"adapter\": {\n";
    ofs << "    \"name\": \"" << json_escape(caps.name) << "\",\n";
    ofs << "    \"vendor\": \"" << vendor_to_string(caps.vendor) << "\",\n";
    ofs << "    \"dedicated_vram_mib\": " << (static_cast<double>(caps.dedicated_vram_bytes) / kMiB) << ",\n";
    ofs << "    \"tiled_resources_tier\": " << caps.tiled_resources_tier << ",\n";
    ofs << "    \"raytracing_tier\": " << caps.raytracing_tier << ",\n";
    ofs << "    \"mesh_shader_tier\": " << caps.mesh_shader_tier << ",\n";
    ofs << "    \"rebar_gpu_upload\": " << (caps.gpu_upload_heap_supported ? "true" : "false") << "\n";
    ofs << "  },\n";
    ofs << "  \"frame_count\": " << rows.size() << ",\n";
    ofs << "  \"frames\": [\n";
    for (std::size_t i = 0; i < rows.size(); ++i) {
        const auto& r = rows[i];
        ofs << "    {"
            << "\"frame\":" << r.frame_index
            << ",\"ts_us\":" << r.timestamp_us
            << ",\"cpu_ms\":" << r.frame_cpu_ms
            << ",\"dxgi_vram_usage_mib\":" << (static_cast<double>(r.dxgi_vram_usage_bytes) / kMiB)
            << ",\"dxgi_vram_budget_mib\":" << (static_cast<double>(r.dxgi_vram_budget_bytes) / kMiB)
            << ",\"logical_mib\":" << (static_cast<double>(r.logical_bytes) / kMiB)
            << ",\"resident_vram_mib\":" << (static_cast<double>(r.resident_vram_bytes) / kMiB)
            << ",\"cold_ram_mib\":" << (static_cast<double>(r.cold_ram_bytes) / kMiB)
            << ",\"tiled_virtual_mib\":" << (static_cast<double>(r.tiled_virtual_bytes) / kMiB)
            << ",\"tiled_mapped_mib\":" << (static_cast<double>(r.tiled_mapped_vram_bytes) / kMiB)
            << ",\"pcie_frame_mib\":" << (static_cast<double>(r.pcie_uploaded_frame_bytes) / kMiB)
            << ",\"pcie_skipped_total_mib\":" << (static_cast<double>(r.pcie_skipped_total_bytes) / kMiB)
            << ",\"demoted_frame\":" << r.demoted_this_frame
            << ",\"demotions_total\":" << r.total_demotions
            << ",\"promotions_total\":" << r.total_promotions
            << ",\"pressure\":\"" << pressure_to_string(r.overall_pressure) << "\""
            << "}" << ((i + 1 < rows.size()) ? ",\n" : "\n");
    }
    ofs << "  ]\n";
    ofs << "}\n";
    return ofs.good() ? Status::Ok : Status::InternalError;
}

Status XumaProfiler::export_csv(const std::string& file_path) const {
    if (file_path.empty()) return Status::InvalidArgument;
    std::ofstream ofs(file_path, std::ios::out | std::ios::trunc);
    if (!ofs.is_open()) return Status::InternalError;

    const auto rows = snapshot();
    ofs << "frame,ts_us,cpu_ms,dxgi_vram_usage_mib,dxgi_vram_budget_mib,logical_mib,resident_vram_mib,cold_ram_mib,tiled_virtual_mib,tiled_mapped_mib,pcie_frame_mib,pcie_skipped_total_mib,demoted_frame,demotions_total,promotions_total,pressure\n";
    ofs << std::fixed << std::setprecision(3);
    for (const auto& r : rows) {
        ofs << r.frame_index << ','
            << r.timestamp_us << ','
            << r.frame_cpu_ms << ','
            << (static_cast<double>(r.dxgi_vram_usage_bytes) / kMiB) << ','
            << (static_cast<double>(r.dxgi_vram_budget_bytes) / kMiB) << ','
            << (static_cast<double>(r.logical_bytes) / kMiB) << ','
            << (static_cast<double>(r.resident_vram_bytes) / kMiB) << ','
            << (static_cast<double>(r.cold_ram_bytes) / kMiB) << ','
            << (static_cast<double>(r.tiled_virtual_bytes) / kMiB) << ','
            << (static_cast<double>(r.tiled_mapped_vram_bytes) / kMiB) << ','
            << (static_cast<double>(r.pcie_uploaded_frame_bytes) / kMiB) << ','
            << (static_cast<double>(r.pcie_skipped_total_bytes) / kMiB) << ','
            << r.demoted_this_frame << ','
            << r.total_demotions << ','
            << r.total_promotions << ','
            << pressure_to_string(r.overall_pressure) << '\n';
    }
    return ofs.good() ? Status::Ok : Status::InternalError;
}

Status XumaProfiler::export_chrome_trace(const std::string& file_path) const {
    if (file_path.empty()) return Status::InvalidArgument;
    std::ofstream ofs(file_path, std::ios::out | std::ios::trunc);
    if (!ofs.is_open()) return Status::InternalError;

    const auto rows = snapshot();
    ofs << std::fixed << std::setprecision(3);
    ofs << "{\"traceEvents\":[\n";
    bool first = true;
    auto emit_comma = [&]() {
        if (!first) ofs << ",\n";
        first = false;
    };

    for (const auto& r : rows) {
        emit_comma();
        ofs << "{\"name\":\"XUMA Memory (MiB)\",\"ph\":\"C\",\"ts\":" << r.timestamp_us
            << ",\"pid\":1,\"args\":{\"ResidentVRAM\":" << (static_cast<double>(r.resident_vram_bytes) / kMiB)
            << ",\"ColdRAM\":" << (static_cast<double>(r.cold_ram_bytes) / kMiB)
            << ",\"TiledMappedVRAM\":" << (static_cast<double>(r.tiled_mapped_vram_bytes) / kMiB)
            << "}}";

        emit_comma();
        ofs << "{\"name\":\"XUMA PCIe (MiB)\",\"ph\":\"C\",\"ts\":" << r.timestamp_us
            << ",\"pid\":1,\"args\":{\"FrameUpload\":" << (static_cast<double>(r.pcie_uploaded_frame_bytes) / kMiB)
            << ",\"DiffSkippedTotal\":" << (static_cast<double>(r.pcie_skipped_total_bytes) / kMiB)
            << "}}";

        if (r.demoted_this_frame > 0) {
            emit_comma();
            ofs << "{\"name\":\"LRU Demotion Pass\",\"ph\":\"i\",\"s\":\"g\",\"ts\":" << r.timestamp_us
                << ",\"pid\":1,\"tid\":1,\"args\":{\"demoted_count\":" << r.demoted_this_frame << "}}";
        }
    }
    ofs << "\n]}\n";
    return ofs.good() ? Status::Ok : Status::InternalError;
}

} // namespace xuma
