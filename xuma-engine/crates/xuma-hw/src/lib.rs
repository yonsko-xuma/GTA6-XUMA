//! XUMA Hardware Detection & Capability Profiling (`xuma-hw`).
//!
//! Produces a structured [`HardwareProfile`] covering:
//! - CPU model and logical core count
//! - System RAM & Windows commit headroom
//! - DirectX 12 / DXGI 1.6 capabilities (including `GPUUploadHeapSupported` / ReBAR,
//!   Tiled Resources Tier, DXR, Mesh Shaders, live DXGI local budget)
//! - Vulkan 1.x capabilities via dynamic `vulkan-1.dll` probing (API version,
//!   extensions, `DEVICE_LOCAL | HOST_VISIBLE` ReBAR heap size, dedicated DMA
//!   transfer queues, sparse residency)

#[cfg(windows)]
mod d3d12_probe;
#[cfg(windows)]
mod vulkan_probe;

use serde::{Deserialize, Serialize};
use xuma_hal::{BackendKind, GfxCapabilities};

/// CPU identification summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CpuProfile {
    pub brand: String,
    pub logical_cores: u32,
}

/// Host RAM & OS commit summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SystemMemoryProfile {
    pub total_phys_bytes: u64,
    pub avail_phys_bytes: u64,
    pub total_pagefile_bytes: u64,
    pub avail_pagefile_bytes: u64,
}

/// DirectX 12 / DXGI adapter profile.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct D3D12Profile {
    pub available: bool,
    pub adapter_name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_bytes: u64,
    pub shared_sys_bytes: u64,
    pub local_budget_bytes: u64,
    pub local_usage_bytes: u64,
    pub is_uma: bool,
    pub gpu_upload_heap_supported: bool,
    pub tiled_resources_tier: u32,
    pub raytracing_tier: u32,
    pub mesh_shader_tier: u32,
    pub error: Option<String>,
}

/// Vulkan physical device profile (probed dynamically via `vulkan-1.dll`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VulkanProfile {
    pub available: bool,
    pub api_version_raw: u32,
    pub api_version_str: String,
    pub device_name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver_version_raw: u32,
    pub dedicated_vram_bytes: u64,
    pub rebar_heap_bytes: u64,
    pub graphics_queues: u32,
    pub async_compute_queues: u32,
    pub dedicated_transfer_queues: u32,
    pub ext_memory_budget: bool,
    pub ext_timeline_semaphore: bool,
    pub ext_synchronization2: bool,
    pub ext_dynamic_rendering: bool,
    pub ext_descriptor_indexing: bool,
    pub ext_descriptor_buffer: bool,
    pub ext_graphics_pipeline_library: bool,
    pub ext_acceleration_structure: bool,
    pub ext_ray_tracing_pipeline: bool,
    pub ext_ray_query: bool,
    pub ext_deferred_host_operations: bool,
    pub ext_buffer_device_address: bool,
    pub sparse_binding: bool,
    pub sparse_residency_image_2d: bool,
    pub error: Option<String>,
}

/// Complete system hardware profile consumed by `xuma-core` and the XUMA Launcher.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub cpu: CpuProfile,
    pub memory: SystemMemoryProfile,
    pub d3d12: D3D12Profile,
    pub vulkan: VulkanProfile,
}

impl HardwareProfile {
    /// Probes the current machine's CPU, RAM, DirectX 12, and Vulkan capabilities.
    pub fn detect() -> Self {
        let cpu = detect_cpu();
        let memory = detect_memory();
        #[cfg(windows)]
        let d3d12 = d3d12_probe::probe_d3d12();
        #[cfg(not(windows))]
        let d3d12 = D3D12Profile::default();

        #[cfg(windows)]
        let vulkan = vulkan_probe::probe_vulkan();
        #[cfg(not(windows))]
        let vulkan = VulkanProfile::default();

        Self {
            cpu,
            memory,
            d3d12,
            vulkan,
        }
    }

    /// True if Resizable BAR is confirmed active on either D3D12 (`GPUUploadHeapSupported`)
    /// or Vulkan (`DEVICE_LOCAL | HOST_VISIBLE` heap > 256 MiB).
    pub fn rebar_active(&self) -> bool {
        self.d3d12.gpu_upload_heap_supported || self.vulkan.rebar_heap_bytes > (256 << 20)
    }

    /// Converts backend capabilities into the HAL-level [`GfxCapabilities`].
    pub fn capabilities_for(&self, backend: BackendKind) -> GfxCapabilities {
        match backend {
            BackendKind::D3D12 => GfxCapabilities {
                backend: Some(BackendKind::D3D12),
                gpu_upload_rebar: self.d3d12.gpu_upload_heap_supported,
                async_transfer_queue: self.d3d12.available,
                async_compute_queue: self.d3d12.available,
                sparse_resources: self.d3d12.tiled_resources_tier >= 2,
                timeline_sync: self.d3d12.available,
                bindless_descriptors: self.d3d12.available,
                ray_tracing_hardware: self.d3d12.raytracing_tier >= 10,
                dedicated_vram_bytes: self.d3d12.dedicated_vram_bytes,
                rebar_heap_bytes: if self.d3d12.gpu_upload_heap_supported {
                    self.d3d12.dedicated_vram_bytes
                } else {
                    0
                },
            },
            BackendKind::Vulkan => GfxCapabilities {
                backend: Some(BackendKind::Vulkan),
                gpu_upload_rebar: self.vulkan.rebar_heap_bytes > (256 << 20),
                async_transfer_queue: self.vulkan.dedicated_transfer_queues > 0,
                async_compute_queue: self.vulkan.async_compute_queues > 0,
                sparse_resources: self.vulkan.sparse_binding && self.vulkan.sparse_residency_image_2d,
                timeline_sync: self.vulkan.ext_timeline_semaphore
                    || vk_version_minor(self.vulkan.api_version_raw) >= 2,
                bindless_descriptors: self.vulkan.ext_descriptor_indexing
                    || self.vulkan.ext_descriptor_buffer,
                ray_tracing_hardware: self.vulkan.ext_acceleration_structure
                    && (self.vulkan.ext_ray_tracing_pipeline || self.vulkan.ext_ray_query),
                dedicated_vram_bytes: self.vulkan.dedicated_vram_bytes,
                rebar_heap_bytes: self.vulkan.rebar_heap_bytes,
            },
        }
    }
}

pub fn vk_version_major(v: u32) -> u32 {
    (v >> 22) & 0x7f
}

pub fn vk_version_minor(v: u32) -> u32 {
    (v >> 12) & 0x3ff
}

pub fn vk_version_patch(v: u32) -> u32 {
    v & 0xfff
}

fn detect_cpu() -> CpuProfile {
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);

    let brand = detect_x86_brand().unwrap_or_else(|| "Unknown CPU".to_string());
    CpuProfile {
        brand,
        logical_cores,
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn detect_x86_brand() -> Option<String> {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid;

    let max_ext = __cpuid(0x8000_0000).eax;
    if max_ext < 0x8000_0004 {
        return None;
    }
    let mut bytes = Vec::with_capacity(48);
    for leaf in 0x8000_0002..=0x8000_0004 {
        let res = __cpuid(leaf);
        bytes.extend_from_slice(&res.eax.to_le_bytes());
        bytes.extend_from_slice(&res.ebx.to_le_bytes());
        bytes.extend_from_slice(&res.ecx.to_le_bytes());
        bytes.extend_from_slice(&res.edx.to_le_bytes());
    }
    let s = String::from_utf8_lossy(&bytes)
        .trim_matches(char::from(0))
        .trim()
        .to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn detect_x86_brand() -> Option<String> {
    None
}

#[cfg(windows)]
fn detect_memory() -> SystemMemoryProfile {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain POD struct with dwLength initialized.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
    if !ok {
        return SystemMemoryProfile::default();
    }
    SystemMemoryProfile {
        total_phys_bytes: m.ullTotalPhys,
        avail_phys_bytes: m.ullAvailPhys,
        total_pagefile_bytes: m.ullTotalPageFile,
        avail_pagefile_bytes: m.ullAvailPageFile,
    }
}

#[cfg(not(windows))]
fn detect_memory() -> SystemMemoryProfile {
    SystemMemoryProfile::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_profile_detect_runs_cleanly() {
        let prof = HardwareProfile::detect();
        assert!(prof.cpu.logical_cores >= 1);
        #[cfg(windows)]
        assert!(prof.memory.total_phys_bytes > 0);
    }
}
