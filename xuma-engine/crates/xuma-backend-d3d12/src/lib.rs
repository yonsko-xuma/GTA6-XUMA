//! XUMA DirectX 12 Backend (`xuma-backend-d3d12`).
//!
//! Implements [`xuma_hal::GfxDevice`] on native Windows DirectX 12 with:
//! - Dynamic DXGI 1.6 `QueryVideoMemoryInfo` (Local + Non-Local)
//! - `D3D12_HEAP_TYPE_DEFAULT`, `D3D12_HEAP_TYPE_GPU_UPLOAD` (ReBAR), `UPLOAD`, `READBACK`
//! - Dedicated `DIRECT` and `COPY` command queues
//! - Real CPU+GPU transfer micro-benchmarking across `ConventionalDirect`,
//!   `AsyncCopyQueue`, and `GpuUploadHeap`

#![cfg(windows)]

pub mod dxr;
pub mod dxr_render;
pub mod raster3d;
pub mod swapchain;

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;
use xuma_hal::{
    BackendKind, BufferId, FenceId, GfxCapabilities, GfxDevice, HalError, MemoryBudgetInfo,
    MemoryTier, ResourceKind, TransferRoute,
};
use xuma_telemetry::{FrameTimeRecorder, FrameTimeStats};

/// Measured transfer benchmark result for one route.
#[derive(Clone, Debug)]
pub struct TransferBenchResult {
    pub backend: BackendKind,
    pub route: TransferRoute,
    pub payload_bytes: u64,
    pub iterations: usize,
    pub avg_cpu_submit_ms: f64,
    pub avg_total_ms: f64,
    pub throughput_gb_s: f64,
    pub frame_stats: FrameTimeStats,
}

struct D3D12TransferRing {
    staging: ID3D12Resource,
    staging_ptr: *mut u8,
    readback: ID3D12Resource,
    readback_ptr: *mut u8,
    cap: u64,
    alloc: ID3D12CommandAllocator,
    cl: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_val: u64,
}

unsafe impl Send for D3D12TransferRing {}

impl Drop for D3D12TransferRing {
    fn drop(&mut self) {
        unsafe {
            self.staging.Unmap(0, None);
            self.readback.Unmap(0, None);
        }
    }
}

pub struct D3D12Device {
    adapter: IDXGIAdapter3,
    device: ID3D12Device,
    direct_queue: ID3D12CommandQueue,
    copy_queue: ID3D12CommandQueue,
    caps: GfxCapabilities,
    adapter_name: String,
    next_id: AtomicU64,
    buffers: Mutex<HashMap<u64, ID3D12Resource>>,
    fences: Mutex<HashMap<u64, ID3D12Fence>>,
    xfer: Mutex<Option<D3D12TransferRing>>,
    event: HANDLE,
}

// SAFETY: D3D12 devices, queues, fences, and resources are free-threaded COM objects.
// Access to internal maps is synchronized via Mutex; `event` is only used under a single wait call.
unsafe impl Send for D3D12Device {}
unsafe impl Sync for D3D12Device {}

impl Drop for D3D12Device {
    fn drop(&mut self) {
        if let Ok(mut b) = self.buffers.lock() {
            b.clear();
        }
        if let Ok(mut f) = self.fences.lock() {
            f.clear();
        }
        if !self.event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

impl D3D12Device {
    pub fn new() -> Result<Self, HalError> {
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }
            .map_err(|e| HalError::Backend(format!("CreateDXGIFactory1: {e}")))?;

        let mut best: Option<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> = None;
        let mut idx = 0u32;
        loop {
            let a = match unsafe { factory.EnumAdapters1(idx) } {
                Ok(a) => a,
                Err(_) => break,
            };
            idx += 1;
            let Ok(d) = (unsafe { a.GetDesc1() }) else {
                continue;
            };
            if (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|(_, prev)| d.DedicatedVideoMemory > prev.DedicatedVideoMemory)
            {
                best = Some((a, d));
            }
        }

        let (adapter1, desc) = best.ok_or(HalError::BackendUnavailable(BackendKind::D3D12))?;
        let adapter: IDXGIAdapter3 = adapter1
            .cast()
            .map_err(|e| HalError::Backend(format!("IDXGIAdapter3 cast: {e}")))?;

        let name_len = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let adapter_name = String::from_utf16_lossy(&desc.Description[..name_len]);

        let mut device: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .map_err(|e| HalError::Backend(format!("D3D12CreateDevice: {e}")))?;
        let device = device.ok_or(HalError::BackendUnavailable(BackendKind::D3D12))?;

        let direct_desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            Priority: D3D12_COMMAND_QUEUE_PRIORITY_NORMAL.0,
            Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
            NodeMask: 0,
        };
        let direct_queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&direct_desc) }
            .map_err(|e| HalError::Backend(format!("CreateCommandQueue(DIRECT): {e}")))?;

        let copy_desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COPY,
            Priority: D3D12_COMMAND_QUEUE_PRIORITY_NORMAL.0,
            Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
            NodeMask: 0,
        };
        let copy_queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&copy_desc) }
            .map_err(|e| HalError::Backend(format!("CreateCommandQueue(COPY): {e}")))?;

        let mut opt16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        let rebar = unsafe {
            device
                .CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS16,
                    (&raw mut opt16).cast(),
                    size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>() as u32,
                )
                .is_ok()
                && opt16.GPUUploadHeapSupported.as_bool()
        };

        let mut opt0 = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        let tiled_tier = if unsafe {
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

        let event = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| HalError::Backend(format!("CreateEventW: {e}")))?;

        let dedicated = desc.DedicatedVideoMemory as u64;
        let caps = GfxCapabilities {
            backend: Some(BackendKind::D3D12),
            gpu_upload_rebar: rebar,
            async_transfer_queue: true,
            async_compute_queue: true,
            sparse_resources: tiled_tier >= 2,
            timeline_sync: true,
            bindless_descriptors: true,
            ray_tracing_hardware: false,
            dedicated_vram_bytes: dedicated,
            rebar_heap_bytes: if rebar { dedicated } else { 0 },
        };

        Ok(Self {
            adapter,
            device,
            direct_queue,
            copy_queue,
            caps,
            adapter_name,
            next_id: AtomicU64::new(1),
            buffers: Mutex::new(HashMap::new()),
            fences: Mutex::new(HashMap::new()),
            xfer: Mutex::new(None),
            event,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    fn create_committed_buffer(
        &self,
        size_bytes: u64,
        tier: MemoryTier,
    ) -> Result<ID3D12Resource, HalError> {
        let (heap_type, init_state) = match tier {
            MemoryTier::LocalVram => (D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON),
            MemoryTier::UploadReBar => {
                if !self.caps.gpu_upload_rebar {
                    return Err(HalError::Backend(
                        "GPUUploadHeapSupported is false on this adapter".to_string(),
                    ));
                }
                (D3D12_HEAP_TYPE_GPU_UPLOAD, D3D12_RESOURCE_STATE_COMMON)
            }
            MemoryTier::HostStaging | MemoryTier::SystemBacking => {
                (D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ)
            }
            MemoryTier::HostReadback => {
                (D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST)
            }
        };

        let heap_props = D3D12_HEAP_PROPERTIES {
            Type: heap_type,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 0,
            VisibleNodeMask: 0,
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: size_bytes.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_NONE,
        };

        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            self.device.CreateCommittedResource(
                &heap_props,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                init_state,
                None,
                &mut res,
            )
        }
        .map_err(|_| HalError::OutOfMemory {
            requested: size_bytes,
            tier,
        })?;
        res.ok_or(HalError::OutOfMemory {
            requested: size_bytes,
            tier,
        })
    }

    /// Runs a real CPU->VRAM transfer micro-benchmark on the chosen route.
    pub fn bench_transfer(
        &self,
        iterations: usize,
        payload_bytes: u64,
        route: TransferRoute,
    ) -> Result<TransferBenchResult, HalError> {
        let iterations = iterations.max(4);
        let host_payload = vec![0xA5u8; payload_bytes as usize];

        let (src_tier, list_type, queue) = match route {
            TransferRoute::ConventionalDirect => (
                MemoryTier::HostStaging,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &self.direct_queue,
            ),
            TransferRoute::AsyncCopyQueue => (
                MemoryTier::HostStaging,
                D3D12_COMMAND_LIST_TYPE_COPY,
                &self.copy_queue,
            ),
            TransferRoute::GpuUploadHeap => (
                MemoryTier::UploadReBar,
                D3D12_COMMAND_LIST_TYPE_COPY,
                &self.copy_queue,
            ),
        };

        let src = self.create_committed_buffer(payload_bytes, src_tier)?;
        let dst = self.create_committed_buffer(payload_bytes, MemoryTier::LocalVram)?;

        let mut mapped_ptr: *mut c_void = std::ptr::null_mut();
        unsafe { src.Map(0, None, Some(&mut mapped_ptr)) }
            .map_err(|e| HalError::Backend(format!("Map src: {e}")))?;

        let allocator: ID3D12CommandAllocator = unsafe { self.device.CreateCommandAllocator(list_type) }
            .map_err(|e| HalError::Backend(format!("CreateCommandAllocator: {e}")))?;
        let list: ID3D12GraphicsCommandList =
            unsafe { self.device.CreateCommandList(0, list_type, &allocator, None) }
                .map_err(|e| HalError::Backend(format!("CreateCommandList: {e}")))?;
        unsafe { list.Close() }.map_err(|e| HalError::Backend(format!("Close: {e}")))?;

        let fence: ID3D12Fence = unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map_err(|e| HalError::Backend(format!("CreateFence: {e}")))?;

        let mut recorder = FrameTimeRecorder::new(iterations);
        let mut total_cpu_ms = 0.0f64;
        let mut total_ms = 0.0f64;

        // 2 warmup iterations
        for i in 0..(iterations + 2) {
            let t0 = Instant::now();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    host_payload.as_ptr(),
                    mapped_ptr.cast::<u8>(),
                    payload_bytes as usize,
                );
            }

            let val = (i + 1) as u64;
            if route == TransferRoute::GpuUploadHeap {
                // ReBAR GPU_UPLOAD: data is ALREADY in local VRAM! Still verify with a lightweight fence/copy
                // only for staging routes; for ReBAR measure pure CPU write-to-VRAM latency.
                let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
                if i >= 2 {
                    total_cpu_ms += elapsed;
                    total_ms += elapsed;
                    recorder.push_ms(elapsed);
                }
                continue;
            }

            unsafe {
                allocator
                    .Reset()
                    .map_err(|e| HalError::Backend(format!("Reset allocator: {e}")))?;
                list.Reset(&allocator, None)
                    .map_err(|e| HalError::Backend(format!("Reset list: {e}")))?;
                list.CopyBufferRegion(&dst, 0, &src, 0, payload_bytes);
                list.Close()
                    .map_err(|e| HalError::Backend(format!("Close list: {e}")))?;
                let cmd_lists = [Some(list.cast::<ID3D12CommandList>().unwrap())];
                queue.ExecuteCommandLists(&cmd_lists);
                queue
                    .Signal(&fence, val)
                    .map_err(|e| HalError::Backend(format!("Signal: {e}")))?;
            }
            let cpu_ms = t0.elapsed().as_secs_f64() * 1000.0;

            if unsafe { fence.GetCompletedValue() } < val {
                unsafe {
                    fence
                        .SetEventOnCompletion(val, self.event)
                        .map_err(|e| HalError::Backend(format!("SetEventOnCompletion: {e}")))?;
                    WaitForSingleObject(self.event, 5000);
                }
            }
            let iter_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if i >= 2 {
                total_cpu_ms += cpu_ms;
                total_ms += iter_ms;
                recorder.push_ms(iter_ms);
            }
        }

        unsafe { src.Unmap(0, None) };

        let avg_cpu = total_cpu_ms / (iterations as f64);
        let avg_tot = total_ms / (iterations as f64);
        let gb = (payload_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
        let throughput_gb_s = if avg_tot > 0.0 {
            gb / (avg_tot / 1000.0)
        } else {
            0.0
        };

        Ok(TransferBenchResult {
            backend: BackendKind::D3D12,
            route,
            payload_bytes,
            iterations,
            avg_cpu_submit_ms: avg_cpu,
            avg_total_ms: avg_tot,
            throughput_gb_s,
            frame_stats: recorder.compute_stats(),
        })
    }
}

impl GfxDevice for D3D12Device {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::D3D12
    }

    fn capabilities(&self) -> GfxCapabilities {
        self.caps.clone()
    }

    fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError> {
        let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe {
            self.adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local)
                .map_err(|e| HalError::Backend(format!("QueryVideoMemoryInfo(LOCAL): {e}")))?;
            self.adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut non_local)
                .map_err(|e| HalError::Backend(format!("QueryVideoMemoryInfo(NON_LOCAL): {e}")))?;
        }
        Ok(MemoryBudgetInfo {
            local_budget_bytes: local.Budget,
            local_usage_bytes: local.CurrentUsage,
            shared_budget_bytes: non_local.Budget,
            shared_usage_bytes: non_local.CurrentUsage,
        })
    }

    fn create_buffer(
        &self,
        size_bytes: u64,
        tier: MemoryTier,
        _kind: ResourceKind,
    ) -> Result<BufferId, HalError> {
        let res = self.create_committed_buffer(size_bytes, tier)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.buffers.lock().unwrap().insert(id, res);
        Ok(BufferId(id))
    }

    fn destroy_buffer(&self, id: BufferId) -> Result<(), HalError> {
        self.buffers
            .lock()
            .unwrap()
            .remove(&id.0)
            .ok_or(HalError::InvalidHandle(id.0))?;
        Ok(())
    }

    fn upload_to_buffer(&self, dst: BufferId, data: &[u8]) -> Result<f64, HalError> {
        let dst_res = {
            let map = self.buffers.lock().unwrap();
            map.get(&dst.0).cloned().ok_or(HalError::InvalidHandle(dst.0))?
        };
        let len = data.len() as u64;
        if len == 0 {
            return Ok(0.0);
        }
        let mut guard = self.xfer.lock().unwrap();
        let need_new = guard.as_ref().is_none_or(|r| r.cap < len);
        if need_new {
            let cap = len.max(64 << 20);
            let staging = self.create_committed_buffer(cap, MemoryTier::HostStaging)?;
            let readback = self.create_committed_buffer(cap, MemoryTier::HostReadback)?;
            let mut sp: *mut c_void = std::ptr::null_mut();
            let mut rp: *mut c_void = std::ptr::null_mut();
            unsafe {
                staging.Map(0, None, Some(&mut sp)).map_err(|e| HalError::Backend(format!("Map(staging): {e}")))?;
                readback.Map(0, None, Some(&mut rp)).map_err(|e| HalError::Backend(format!("Map(readback): {e}")))?;
            }
            let alloc: ID3D12CommandAllocator = unsafe {
                self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
            }
            .map_err(|e| HalError::Backend(format!("CreateCommandAllocator(COPY): {e}")))?;
            let cl: ID3D12GraphicsCommandList = unsafe {
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &alloc, None)
            }
            .map_err(|e| HalError::Backend(format!("CreateCommandList(COPY): {e}")))?;
            unsafe { cl.Close().unwrap() };
            let fence: ID3D12Fence = unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
                .map_err(|e| HalError::Backend(format!("CreateFence(ring): {e}")))?;
            *guard = Some(D3D12TransferRing {
                staging,
                staging_ptr: sp.cast(),
                readback,
                readback_ptr: rp.cast(),
                cap,
                alloc,
                cl,
                fence,
                fence_val: 0,
            });
        }
        let ring = guard.as_mut().unwrap();
        ring.fence_val += 1;
        let sig = ring.fence_val;

        let t0 = Instant::now();
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ring.staging_ptr, data.len());
            ring.alloc.Reset().unwrap();
            ring.cl.Reset(&ring.alloc, None).unwrap();
            ring.cl.CopyBufferRegion(&dst_res, 0, &ring.staging, 0, len);
            ring.cl.Close().map_err(|e| HalError::Backend(format!("Close(upload): {e}")))?;
            let lists = [Some(ring.cl.cast::<ID3D12CommandList>().unwrap())];
            self.copy_queue.ExecuteCommandLists(&lists);
            self.copy_queue
                .Signal(&ring.fence, sig)
                .map_err(|e| HalError::Backend(format!("Signal(upload): {e}")))?;
            if ring.fence.GetCompletedValue() < sig {
                ring.fence.SetEventOnCompletion(sig, self.event).unwrap();
                WaitForSingleObject(self.event, 10_000);
            }
        }
        Ok(t0.elapsed().as_secs_f64() * 1000.0)
    }

    fn readback_from_buffer(&self, src: BufferId, out: &mut [u8]) -> Result<f64, HalError> {
        let src_res = {
            let map = self.buffers.lock().unwrap();
            map.get(&src.0).cloned().ok_or(HalError::InvalidHandle(src.0))?
        };
        let len = out.len() as u64;
        if len == 0 {
            return Ok(0.0);
        }
        let mut guard = self.xfer.lock().unwrap();
        let need_new = guard.as_ref().is_none_or(|r| r.cap < len);
        if need_new {
            let cap = len.max(64 << 20);
            let staging = self.create_committed_buffer(cap, MemoryTier::HostStaging)?;
            let readback = self.create_committed_buffer(cap, MemoryTier::HostReadback)?;
            let mut sp: *mut c_void = std::ptr::null_mut();
            let mut rp: *mut c_void = std::ptr::null_mut();
            unsafe {
                staging.Map(0, None, Some(&mut sp)).map_err(|e| HalError::Backend(format!("Map(staging): {e}")))?;
                readback.Map(0, None, Some(&mut rp)).map_err(|e| HalError::Backend(format!("Map(readback): {e}")))?;
            }
            let alloc: ID3D12CommandAllocator = unsafe {
                self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
            }
            .map_err(|e| HalError::Backend(format!("CreateCommandAllocator(RB): {e}")))?;
            let cl: ID3D12GraphicsCommandList = unsafe {
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &alloc, None)
            }
            .map_err(|e| HalError::Backend(format!("CreateCommandList(RB): {e}")))?;
            unsafe { cl.Close().unwrap() };
            let fence: ID3D12Fence = unsafe { self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
                .map_err(|e| HalError::Backend(format!("CreateFence(RB): {e}")))?;
            *guard = Some(D3D12TransferRing {
                staging,
                staging_ptr: sp.cast(),
                readback,
                readback_ptr: rp.cast(),
                cap,
                alloc,
                cl,
                fence,
                fence_val: 0,
            });
        }
        let ring = guard.as_mut().unwrap();
        ring.fence_val += 1;
        let sig = ring.fence_val;

        let t0 = Instant::now();
        unsafe {
            ring.alloc.Reset().unwrap();
            ring.cl.Reset(&ring.alloc, None).unwrap();
            ring.cl.CopyBufferRegion(&ring.readback, 0, &src_res, 0, len);
            ring.cl.Close().map_err(|e| HalError::Backend(format!("Close(RB): {e}")))?;
            let lists = [Some(ring.cl.cast::<ID3D12CommandList>().unwrap())];
            self.copy_queue.ExecuteCommandLists(&lists);
            self.copy_queue
                .Signal(&ring.fence, sig)
                .map_err(|e| HalError::Backend(format!("Signal(RB): {e}")))?;
            if ring.fence.GetCompletedValue() < sig {
                ring.fence.SetEventOnCompletion(sig, self.event).unwrap();
                WaitForSingleObject(self.event, 10_000);
            }
            std::ptr::copy_nonoverlapping(ring.readback_ptr, out.as_mut_ptr(), out.len());
        }
        Ok(t0.elapsed().as_secs_f64() * 1000.0)
    }

    fn create_fence(&self, initial_value: u64) -> Result<FenceId, HalError> {
        let f: ID3D12Fence = unsafe { self.device.CreateFence(initial_value, D3D12_FENCE_FLAG_NONE) }
            .map_err(|e| HalError::Backend(format!("CreateFence: {e}")))?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.fences.lock().unwrap().insert(id, f);
        Ok(FenceId(id))
    }

    fn completed_fence_value(&self, fence: FenceId) -> Result<u64, HalError> {
        let map = self.fences.lock().unwrap();
        let f = map.get(&fence.0).ok_or(HalError::InvalidHandle(fence.0))?;
        Ok(unsafe { f.GetCompletedValue() })
    }

    fn wait_fence_cpu(&self, fence: FenceId, value: u64, timeout_ms: u32) -> Result<bool, HalError> {
        let f = {
            let map = self.fences.lock().unwrap();
            map.get(&fence.0)
                .cloned()
                .ok_or(HalError::InvalidHandle(fence.0))?
        };
        if unsafe { f.GetCompletedValue() } >= value {
            return Ok(true);
        }
        unsafe {
            f.SetEventOnCompletion(value, self.event)
                .map_err(|e| HalError::Backend(format!("SetEventOnCompletion: {e}")))?;
            Ok(WaitForSingleObject(self.event, timeout_ms) == WAIT_OBJECT_0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3d12_device_alloc_budget_and_copy_bench() {
        let dev = D3D12Device::new().expect("D3D12 device should initialize on Windows");
        let budget = dev.query_memory_budget().unwrap();
        assert!(budget.local_budget_bytes > 0);

        let buf = dev
            .create_buffer(65536, MemoryTier::LocalVram, ResourceKind::StructuredBuffer)
            .unwrap();
        dev.destroy_buffer(buf).unwrap();

        let fence = dev.create_fence(7).unwrap();
        assert_eq!(dev.completed_fence_value(fence).unwrap(), 7);
        assert!(dev.wait_fence_cpu(fence, 7, 100).unwrap());

        let res = dev
            .bench_transfer(4, 1 << 20, TransferRoute::AsyncCopyQueue)
            .unwrap();
        assert!(res.avg_total_ms > 0.0);
        assert!(res.throughput_gb_s > 0.0);
    }
}
