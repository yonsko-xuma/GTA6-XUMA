#include "xuma/xuma_device_manager.hpp"

#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <intrin.h>
#include <psapi.h>
#include <wrl/client.h>

#include <algorithm>
#include <cctype>
#include <cstring>
#include <utility>

namespace xuma {

namespace {

using Microsoft::WRL::ComPtr;

// ABI-exact struct for D3D12_FEATURE_D3D12_OPTIONS16 (feature enum 48, Agility SDK 1.610+ / Win11 23H2+).
// Probed gracefully at runtime so XUMA compiles cleanly against Windows SDK 10.0.19041.0+.
struct XumaD3D12FeatureDataOptions16 {
    BOOL DynamicDepthBiasSupported;
    BOOL GPUUploadHeapSupported;
};

constexpr D3D12_FEATURE kFeatureOptions16 = static_cast<D3D12_FEATURE>(48);

std::string wide_to_utf8(const wchar_t* wstr) {
    if (!wstr || wstr[0] == L'\0') {
        return {};
    }
    const int needed = WideCharToMultiByte(CP_UTF8, 0, wstr, -1, nullptr, 0, nullptr, nullptr);
    if (needed <= 1) {
        return {};
    }
    std::string out(static_cast<std::size_t>(needed - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, wstr, -1, out.data(), needed, nullptr, nullptr);
    return out;
}

std::string to_lower_ascii(std::string s) {
    std::transform(s.begin(), s.end(), s.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    return s;
}

GpuVendor classify_vendor(std::uint32_t vendor_id) noexcept {
    switch (vendor_id) {
        case 0x10DE: return GpuVendor::Nvidia;
        case 0x1002: return GpuVendor::Amd;
        case 0x8086: return GpuVendor::Intel;
        case 0x1414: return GpuVendor::MicrosoftWarp;
        default: return GpuVendor::Unknown;
    }
}

AdapterCapabilities describe_adapter_basic(const DXGI_ADAPTER_DESC1& desc) {
    AdapterCapabilities caps{};
    caps.name = wide_to_utf8(desc.Description);
    caps.vendor_id = desc.VendorId;
    caps.vendor = classify_vendor(desc.VendorId);
    caps.device_id = desc.DeviceId;
    caps.subsys_id = desc.SubSysId;
    caps.revision = desc.Revision;
    caps.luid = (static_cast<std::uint64_t>(static_cast<std::uint32_t>(desc.AdapterLuid.HighPart)) << 32) |
                static_cast<std::uint64_t>(desc.AdapterLuid.LowPart);
    caps.dedicated_vram_bytes = static_cast<std::uint64_t>(desc.DedicatedVideoMemory);
    caps.dedicated_sys_bytes = static_cast<std::uint64_t>(desc.DedicatedSystemMemory);
    caps.shared_sys_bytes = static_cast<std::uint64_t>(desc.SharedSystemMemory);
    caps.is_software = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
    return caps;
}

bool detect_cpu_avx2() noexcept {
    int info[4]{};
    __cpuid(info, 0);
    if (info[0] < 7) return false;
    int info1[4]{};
    __cpuid(info1, 1);
    const bool osxsave = (info1[2] & (1 << 27)) != 0;
    const bool avx = (info1[2] & (1 << 28)) != 0;
    if (!osxsave || !avx) return false;
    const unsigned long long xcr0 = _xgetbv(0);
    if ((xcr0 & 0x6ULL) != 0x6ULL) return false;
    int info7[4]{};
    __cpuidex(info7, 7, 0);
    return (info7[1] & (1 << 5)) != 0;
}

TdrSettings query_tdr_settings() noexcept {
    TdrSettings tdr{};
    constexpr wchar_t kKey[] = L"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers";
    auto read_dword = [&](const wchar_t* name, std::uint32_t& out_val) -> bool {
        DWORD val = 0;
        DWORD sz = sizeof(val);
        const LSTATUS st = RegGetValueW(HKEY_LOCAL_MACHINE, kKey, name, RRF_RT_REG_DWORD, nullptr, &val, &sz);
        if (st == ERROR_SUCCESS) {
            out_val = static_cast<std::uint32_t>(val);
            return true;
        }
        return false;
    };
    tdr.has_level = read_dword(L"TdrLevel", tdr.level);
    tdr.has_delay = read_dword(L"TdrDelay", tdr.delay_sec);
    tdr.has_ddi_delay = read_dword(L"TdrDdiDelay", tdr.ddi_delay_sec);
    return tdr;
}

void probe_device_features(ID3D12Device* device, AdapterCapabilities& caps) {
    caps.cpu_avx2_supported = detect_cpu_avx2();
    caps.tdr = query_tdr_settings();
    if (!device) {
        return;
    }

    // Architecture / UMA detection
    D3D12_FEATURE_DATA_ARCHITECTURE1 arch1{};
    arch1.NodeIndex = 0;
    if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, &arch1, sizeof(arch1)))) {
        caps.is_uma = arch1.UMA != FALSE;
        caps.is_cache_coherent_uma = arch1.CacheCoherentUMA != FALSE;
    } else {
        D3D12_FEATURE_DATA_ARCHITECTURE arch0{};
        arch0.NodeIndex = 0;
        if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE, &arch0, sizeof(arch0)))) {
            caps.is_uma = arch0.UMA != FALSE;
            caps.is_cache_coherent_uma = arch0.CacheCoherentUMA != FALSE;
        }
    }

    // Core options (Tiled Resources & Resource Heap Tier)
    D3D12_FEATURE_DATA_D3D12_OPTIONS opts0{};
    if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &opts0, sizeof(opts0)))) {
        caps.tiled_resources_tier = static_cast<std::uint32_t>(opts0.TiledResourcesTier);
        caps.resource_heap_tier = static_cast<std::uint32_t>(opts0.ResourceHeapTier);
    }

    // Raytracing Tier (Options5)
    D3D12_FEATURE_DATA_D3D12_OPTIONS5 opts5{};
    if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, &opts5, sizeof(opts5)))) {
        caps.raytracing_tier = static_cast<std::uint32_t>(opts5.RaytracingTier);
    }

    // Mesh Shader Tier (Options7)
    D3D12_FEATURE_DATA_D3D12_OPTIONS7 opts7{};
    if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, &opts7, sizeof(opts7)))) {
        caps.mesh_shader_tier = static_cast<std::uint32_t>(opts7.MeshShaderTier);
    }

    // Resizable BAR / GPU Upload Heap (Options16, graceful runtime check)
    XumaD3D12FeatureDataOptions16 opts16{};
    if (SUCCEEDED(device->CheckFeatureSupport(kFeatureOptions16, &opts16, sizeof(opts16)))) {
        caps.gpu_upload_heap_supported = opts16.GPUUploadHeapSupported != FALSE;
    }

    // Highest feature level (0xc200 == D3D_FEATURE_LEVEL_12_2, supported on Win11 / Agility SDK)
    static constexpr D3D_FEATURE_LEVEL kLevels[] = {
        static_cast<D3D_FEATURE_LEVEL>(0xc200),
        D3D_FEATURE_LEVEL_12_1,
        D3D_FEATURE_LEVEL_12_0,
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
    };
    D3D12_FEATURE_DATA_FEATURE_LEVELS fl{};
    fl.NumFeatureLevels = static_cast<UINT>(std::size(kLevels));
    fl.pFeatureLevelsRequested = kLevels;
    if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS, &fl, sizeof(fl)))) {
        caps.max_feature_level = static_cast<std::uint32_t>(fl.MaxSupportedFeatureLevel);
    }
}

SystemMemorySnapshot query_system_memory() {
    SystemMemorySnapshot snap{};

    SYSTEM_INFO si{};
    GetSystemInfo(&si);
    snap.logical_cpu_threads = si.dwNumberOfProcessors > 0 ? si.dwNumberOfProcessors : 1;

    MEMORYSTATUSEX ms{};
    ms.dwLength = sizeof(ms);
    if (GlobalMemoryStatusEx(&ms) != FALSE) {
        snap.total_physical_bytes = ms.ullTotalPhys;
        snap.available_physical_bytes = ms.ullAvailPhys;
        snap.total_commit_limit_bytes = ms.ullTotalPageFile;
        snap.available_commit_bytes = ms.ullAvailPageFile;
    }

    PROCESS_MEMORY_COUNTERS_EX pmc{};
    pmc.cb = sizeof(pmc);
    if (GetProcessMemoryInfo(GetCurrentProcess(), reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&pmc), sizeof(pmc)) != FALSE) {
        snap.process_working_set_bytes = static_cast<std::uint64_t>(pmc.WorkingSetSize);
        snap.process_private_commit_bytes = static_cast<std::uint64_t>(pmc.PrivateUsage);
    }
    return snap;
}

} // namespace

struct DeviceManager::Impl {
    ComPtr<IDXGIFactory6> factory;
    ComPtr<IDXGIAdapter3> adapter;
    ComPtr<ID3D12Device> device;
    AdapterCapabilities caps{};
    HANDLE budget_event = nullptr;
    DWORD budget_cookie = 0;
    bool budget_registered = false;
    bool initialized = false;
};

DeviceManager::DeviceManager() : impl_(std::make_unique<Impl>()) {}

DeviceManager::~DeviceManager() {
    shutdown();
}

DeviceManager::DeviceManager(DeviceManager&&) noexcept = default;
DeviceManager& DeviceManager::operator=(DeviceManager&&) noexcept = default;

std::vector<AdapterCapabilities> DeviceManager::enumerate_adapters(bool include_software) {
    std::vector<AdapterCapabilities> list;
    ComPtr<IDXGIFactory6> factory;
    if (FAILED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)))) {
        return list;
    }

    for (UINT idx = 0;; ++idx) {
        ComPtr<IDXGIAdapter1> adapter1;
        if (FAILED(factory->EnumAdapterByGpuPreference(idx, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter1)))) {
            break;
        }
        DXGI_ADAPTER_DESC1 desc{};
        if (FAILED(adapter1->GetDesc1(&desc))) {
            continue;
        }
        const bool is_sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
        if (is_sw && !include_software) {
            continue;
        }
        list.push_back(describe_adapter_basic(desc));
    }
    return list;
}

Status DeviceManager::initialize(const ContextConfig& config) {
    shutdown();

    const bool attaching_external = (config.external_d3d12_device != nullptr);

    if (!attaching_external && config.enable_d3d12_debug_layer) {
        ComPtr<ID3D12Debug> debug_ctrl;
        if (SUCCEEDED(D3D12GetDebugInterface(IID_PPV_ARGS(&debug_ctrl)))) {
            debug_ctrl->EnableDebugLayer();
        }
    }

    const UINT factory_flags = (!attaching_external && config.enable_d3d12_debug_layer) ? DXGI_CREATE_FACTORY_DEBUG : 0;
    if (FAILED(CreateDXGIFactory2(factory_flags, IID_PPV_ARGS(&impl_->factory)))) {
        return Status::DeviceCreationFailed;
    }

    DXGI_ADAPTER_DESC1 chosen_desc{};

    if (attaching_external) {
        // Non-destructive attach to an existing host engine ID3D12Device (AddRef via ComPtr)
        impl_->device = static_cast<ID3D12Device*>(config.external_d3d12_device);

        ComPtr<IDXGIAdapter1> adapter1;
        if (config.external_dxgi_adapter != nullptr) {
            IUnknown* unk = static_cast<IUnknown*>(config.external_dxgi_adapter);
            if (FAILED(unk->QueryInterface(IID_PPV_ARGS(&adapter1)))) {
                shutdown();
                return Status::InvalidArgument;
            }
        } else {
            const LUID luid = impl_->device->GetAdapterLuid();
            if (FAILED(impl_->factory->EnumAdapterByLuid(luid, IID_PPV_ARGS(&adapter1)))) {
                shutdown();
                return Status::NoCompatibleAdapter;
            }
        }

        if (FAILED(adapter1->GetDesc1(&chosen_desc)) || FAILED(adapter1.As(&impl_->adapter))) {
            shutdown();
            return Status::UnsupportedFeature;
        }
    } else {
        ComPtr<IDXGIAdapter1> chosen_adapter;

        if (config.adapter_preference == AdapterPreference::SoftwareWarp) {
            if (FAILED(impl_->factory->EnumWarpAdapter(IID_PPV_ARGS(&chosen_adapter)))) {
                shutdown();
                return Status::NoCompatibleAdapter;
            }
            if (FAILED(chosen_adapter->GetDesc1(&chosen_desc))) {
                shutdown();
                return Status::QueryFailed;
            }
        } else {
            const DXGI_GPU_PREFERENCE pref = (config.adapter_preference == AdapterPreference::MinimumPower)
                                                 ? DXGI_GPU_PREFERENCE_MINIMUM_POWER
                                                 : DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE;
            const std::string filter_lower = to_lower_ascii(config.adapter_name_filter);

            for (UINT idx = 0;; ++idx) {
                ComPtr<IDXGIAdapter1> cand;
                if (FAILED(impl_->factory->EnumAdapterByGpuPreference(idx, pref, IID_PPV_ARGS(&cand)))) {
                    break;
                }
                DXGI_ADAPTER_DESC1 desc{};
                if (FAILED(cand->GetDesc1(&desc))) {
                    continue;
                }
                if ((desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0) {
                    continue;
                }
                if (!filter_lower.empty()) {
                    const std::string name_lower = to_lower_ascii(wide_to_utf8(desc.Description));
                    if (name_lower.find(filter_lower) == std::string::npos) {
                        continue;
                    }
                }
                // Verify D3D12_12_0 device creation compatibility
                if (SUCCEEDED(D3D12CreateDevice(cand.Get(), D3D_FEATURE_LEVEL_12_0, _uuidof(ID3D12Device), nullptr))) {
                    chosen_adapter = std::move(cand);
                    chosen_desc = desc;
                    break;
                }
            }
        }

        if (!chosen_adapter) {
            shutdown();
            return Status::NoCompatibleAdapter;
        }

        if (FAILED(chosen_adapter.As(&impl_->adapter))) {
            shutdown();
            return Status::UnsupportedFeature;
        }

        if (FAILED(D3D12CreateDevice(impl_->adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&impl_->device)))) {
            shutdown();
            return Status::DeviceCreationFailed;
        }
    }

    impl_->caps = describe_adapter_basic(chosen_desc);
    probe_device_features(impl_->device.Get(), impl_->caps);

    // Subscribe to OS/WDDM video memory budget change notifications
    impl_->budget_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (impl_->budget_event != nullptr) {
        if (SUCCEEDED(impl_->adapter->RegisterVideoMemoryBudgetChangeNotificationEvent(impl_->budget_event, &impl_->budget_cookie))) {
            impl_->budget_registered = true;
        }
    }

    impl_->initialized = true;

    // Optional initial VRAM reservation so WDDM prioritizes this process within safe bounds
    if (config.request_vram_reservation && !impl_->caps.is_software) {
        DXGI_QUERY_VIDEO_MEMORY_INFO local_info{};
        if (SUCCEEDED(impl_->adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &local_info))) {
            const double frac = std::clamp(config.reservation_fraction, 0.0, 0.90);
            const std::uint64_t target = static_cast<std::uint64_t>(static_cast<double>(local_info.AvailableForReservation) * frac);
            if (target > 0) {
                (void)set_vram_reservation(target);
            }
        }
    }

    return Status::Ok;
}

void DeviceManager::shutdown() noexcept {
    if (!impl_) {
        return;
    }
    // Strict reverse-order release of every acquired resource
    if (impl_->budget_registered && impl_->adapter) {
        impl_->adapter->UnregisterVideoMemoryBudgetChangeNotification(impl_->budget_cookie);
        impl_->budget_registered = false;
        impl_->budget_cookie = 0;
    }
    if (impl_->budget_event != nullptr) {
        CloseHandle(impl_->budget_event);
        impl_->budget_event = nullptr;
    }
    impl_->device.Reset();
    impl_->adapter.Reset();
    impl_->factory.Reset();
    impl_->caps = {};
    impl_->initialized = false;
}

bool DeviceManager::is_initialized() const noexcept {
    return impl_ && impl_->initialized;
}

const AdapterCapabilities& DeviceManager::capabilities() const noexcept {
    static const AdapterCapabilities kEmpty{};
    return impl_ ? impl_->caps : kEmpty;
}

Status DeviceManager::sample_telemetry(std::uint64_t frame_index, MemoryTelemetrySnapshot& out_snapshot) const {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }

    if (FAILED(impl_->device->GetDeviceRemovedReason())) {
        return Status::DeviceRemoved;
    }

    DXGI_QUERY_VIDEO_MEMORY_INFO local_info{};
    DXGI_QUERY_VIDEO_MEMORY_INFO non_local_info{};
    if (FAILED(impl_->adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &local_info))) {
        return Status::QueryFailed;
    }
    if (FAILED(impl_->adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &non_local_info))) {
        return Status::QueryFailed;
    }

    MemoryTelemetrySnapshot snap{};
    snap.frame_index = frame_index;

    snap.vram_local.budget_bytes = local_info.Budget;
    snap.vram_local.current_usage_bytes = local_info.CurrentUsage;
    snap.vram_local.available_for_reservation_bytes = local_info.AvailableForReservation;
    snap.vram_local.current_reservation_bytes = local_info.CurrentReservation;

    snap.vram_non_local.budget_bytes = non_local_info.Budget;
    snap.vram_non_local.current_usage_bytes = non_local_info.CurrentUsage;
    snap.vram_non_local.available_for_reservation_bytes = non_local_info.AvailableForReservation;
    snap.vram_non_local.current_reservation_bytes = non_local_info.CurrentReservation;

    snap.system = query_system_memory();

    if (impl_->budget_event != nullptr) {
        snap.budget_change_signaled = (WaitForSingleObject(impl_->budget_event, 0) == WAIT_OBJECT_0);
    }

    snap.vram_pressure = classify_vram_pressure(snap.vram_local.current_usage_bytes, snap.vram_local.budget_bytes);
    snap.commit_pressure = classify_commit_pressure(snap.system.available_commit_bytes);
    snap.overall_pressure = max_pressure(snap.vram_pressure, snap.commit_pressure);

    out_snapshot = snap;
    return Status::Ok;
}

Status DeviceManager::set_vram_reservation(std::uint64_t bytes) {
    if (!is_initialized()) {
        return Status::NotInitialized;
    }
    const HRESULT hr = impl_->adapter->SetVideoMemoryReservation(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, bytes);
    return SUCCEEDED(hr) ? Status::Ok : Status::QueryFailed;
}

ID3D12Device* DeviceManager::native_d3d12_device() const noexcept {
    return impl_ ? impl_->device.Get() : nullptr;
}

IDXGIAdapter3* DeviceManager::native_dxgi_adapter() const noexcept {
    return impl_ ? impl_->adapter.Get() : nullptr;
}

} // namespace xuma
