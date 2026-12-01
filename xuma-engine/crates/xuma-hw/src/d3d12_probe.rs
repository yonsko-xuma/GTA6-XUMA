//! Real DirectX 12 & DXGI 1.6 hardware probe.

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::D3D12Profile;

pub(crate) fn probe_d3d12() -> D3D12Profile {
    match probe_inner() {
        Ok(p) => p,
        Err(e) => D3D12Profile {
            available: false,
            error: Some(e),
            ..Default::default()
        },
    }
}

fn probe_inner() -> Result<D3D12Profile, String> {
    // SAFETY: DXGI factory creation and adapter enumeration are standard Win32 COM calls.
    let factory: IDXGIFactory4 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| format!("CreateDXGIFactory1: {e}"))?;

    let mut best_adapter: Option<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> = None;
    let mut index = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(index) } {
            Ok(a) => a,
            Err(_) => break,
        };
        index += 1;
        let desc = match unsafe { adapter.GetDesc1() } {
            Ok(d) => d,
            Err(_) => continue,
        };
        // Skip software WARP adapters.
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let better = best_adapter
            .as_ref()
            .is_none_or(|(_, prev)| desc.DedicatedVideoMemory > prev.DedicatedVideoMemory);
        if better {
            best_adapter = Some((adapter, desc));
        }
    }

    let (adapter, desc) = best_adapter.ok_or_else(|| "no hardware DXGI adapter found".to_string())?;

    let name_len = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let adapter_name = String::from_utf16_lossy(&desc.Description[..name_len]);

    let (local_budget_bytes, local_usage_bytes) = if let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() {
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        if unsafe { adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.is_ok() {
            (info.Budget, info.CurrentUsage)
        } else {
            (0, 0)
        }
    } else {
        (0, 0)
    };

    let mut device: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }
        .map_err(|e| format!("D3D12CreateDevice: {e}"))?;
    let device = device.ok_or_else(|| "D3D12CreateDevice returned null".to_string())?;

    let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
    let is_uma = unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_ARCHITECTURE1,
                (&raw mut arch).cast(),
                size_of::<D3D12_FEATURE_DATA_ARCHITECTURE1>() as u32,
            )
            .is_ok()
            && arch.UMA.as_bool()
    };

    let mut opt0 = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    let tiled_resources_tier = if unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS,
                (&raw mut opt0).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
            )
            .is_ok()
    } {
        opt0.TiledResourcesTier.0 as u32
    } else {
        0
    };

    let mut opt5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    let raytracing_tier = if unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS5,
                (&raw mut opt5).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>() as u32,
            )
            .is_ok()
    } {
        opt5.RaytracingTier.0 as u32
    } else {
        0
    };

    let mut opt7 = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
    let mesh_shader_tier = if unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS7,
                (&raw mut opt7).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS7>() as u32,
            )
            .is_ok()
    } {
        opt7.MeshShaderTier.0 as u32
    } else {
        0
    };

    let mut opt16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
    let gpu_upload_heap_supported = unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS16,
                (&raw mut opt16).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>() as u32,
            )
            .is_ok()
            && opt16.GPUUploadHeapSupported.as_bool()
    };

    Ok(D3D12Profile {
        available: true,
        adapter_name,
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        dedicated_vram_bytes: desc.DedicatedVideoMemory as u64,
        shared_sys_bytes: desc.SharedSystemMemory as u64,
        local_budget_bytes,
        local_usage_bytes,
        is_uma,
        gpu_upload_heap_supported,
        tiled_resources_tier,
        raytracing_tier,
        mesh_shader_tier,
        error: None,
    })
}
