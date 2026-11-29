#pragma once

#include "xuma/xuma_types.hpp"

#include <memory>
#include <vector>

struct ID3D12Device;
struct IDXGIAdapter3;

namespace xuma {

/// Manages GPU discovery, capability probing, DXGI budget notifications, and system memory telemetry.
/// Cleanly isolates DirectX 12 / DXGI 1.6 behind a vendor-neutral interface (NVIDIA / AMD / Intel).
class DeviceManager {
public:
    DeviceManager();
    ~DeviceManager();

    DeviceManager(const DeviceManager&) = delete;
    DeviceManager& operator=(const DeviceManager&) = delete;
    DeviceManager(DeviceManager&&) noexcept;
    DeviceManager& operator=(DeviceManager&&) noexcept;

    /// Enumerate all available hardware (and optionally WARP) adapters without creating a device.
    static std::vector<AdapterCapabilities> enumerate_adapters(bool include_software = false);

    /// Initialize DXGI factory, select adapter, create D3D12 device, probe capabilities,
    /// and subscribe to DXGI video memory budget change notifications.
    Status initialize(const ContextConfig& config);

    /// Release all D3D12/DXGI resources and unregister budget change notifications in reverse order.
    void shutdown() noexcept;

    bool is_initialized() const noexcept;

    /// Capabilities of the active selected GPU adapter.
    const AdapterCapabilities& capabilities() const noexcept;

    /// Query live Local VRAM, Non-Local Shared VRAM, Windows RAM/Commit, and pressure levels.
    Status sample_telemetry(std::uint64_t frame_index, MemoryTelemetrySnapshot& out_snapshot) const;

    /// Request a DXGI video memory reservation for the local VRAM segment.
    Status set_vram_reservation(std::uint64_t bytes);

    /// Non-owning native handles for downstream XUMA managers (Memory, Transfer, Sync).
    ID3D12Device* native_d3d12_device() const noexcept;
    IDXGIAdapter3* native_dxgi_adapter() const noexcept;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

} // namespace xuma
