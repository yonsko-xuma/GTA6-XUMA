//! XUMA DirectX 12 Swapchain & Presentation Renderer (`xuma-backend-d3d12/src/swapchain.rs`).
//!
//! Real GPU presentation over `IDXGIFactory4` + `IDXGISwapChain3` (triple buffering,
//! RTV descriptor heap, per-frame command allocators, per-frame fences, safe resize,
//! device-lost handling, and clean GPU-idle teardown).

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;
use xuma_hal::{
    BackendKind, FramePresentReport, GfxRenderer, GfxSwapchain, HalError, MemoryBudgetInfo,
    SwapchainDesc, WindowHandle,
};

pub struct D3D12SwapchainRenderer {
    adapter: IDXGIAdapter3,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    swapchain: IDXGISwapChain3,
    rtv_heap: ID3D12DescriptorHeap,
    rtv_stride: usize,
    backbuffers: Vec<ID3D12Resource>,
    allocators: Vec<ID3D12CommandAllocator>,
    cmd_list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_values: Vec<u64>,
    next_fence: u64,
    event: HANDLE,
    gpu_name: String,
    width: u32,
    height: u32,
    buffer_count: u32,
    vsync: bool,
    frame_index: u64,
}

impl D3D12SwapchainRenderer {
    pub fn new(window: WindowHandle, desc: SwapchainDesc) -> Result<Self, HalError> {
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

        let (adapter1, adesc) = best.ok_or(HalError::BackendUnavailable(BackendKind::D3D12))?;
        let adapter: IDXGIAdapter3 = adapter1
            .cast()
            .map_err(|e| HalError::Backend(format!("IDXGIAdapter3 cast: {e}")))?;

        let name_len = adesc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(adesc.Description.len());
        let gpu_name = String::from_utf16_lossy(&adesc.Description[..name_len]);

        let mut device: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .map_err(|e| HalError::Backend(format!("D3D12CreateDevice: {e}")))?;
        let device = device.ok_or(HalError::BackendUnavailable(BackendKind::D3D12))?;

        let qdesc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            Priority: D3D12_COMMAND_QUEUE_PRIORITY_NORMAL.0,
            Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
            NodeMask: 0,
        };
        let queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&qdesc) }
            .map_err(|e| HalError::Backend(format!("CreateCommandQueue: {e}")))?;

        let buffer_count = desc.buffer_count.clamp(2, 3);
        let width = desc.width.max(1);
        let height = desc.height.max(1);
        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: buffer_count,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
            Flags: 0,
        };

        let hwnd = HWND(window.raw_window as *mut _);
        let sc1: IDXGISwapChain1 = unsafe {
            factory.CreateSwapChainForHwnd(&queue, hwnd, &sc_desc, None, None)
        }
        .map_err(|e| HalError::Backend(format!("CreateSwapChainForHwnd: {e}")))?;
        let swapchain: IDXGISwapChain3 = sc1
            .cast()
            .map_err(|e| HalError::Backend(format!("IDXGISwapChain3 cast: {e}")))?;

        let heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            NumDescriptors: buffer_count,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            NodeMask: 0,
        };
        let rtv_heap: ID3D12DescriptorHeap = unsafe { device.CreateDescriptorHeap(&heap_desc) }
            .map_err(|e| HalError::Backend(format!("CreateDescriptorHeap(RTV): {e}")))?;
        let rtv_stride =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) }
                as usize;

        let mut allocators = Vec::with_capacity(buffer_count as usize);
        for _ in 0..buffer_count {
            let a: ID3D12CommandAllocator = unsafe {
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            }
            .map_err(|e| HalError::Backend(format!("CreateCommandAllocator: {e}")))?;
            allocators.push(a);
        }

        let cmd_list: ID3D12GraphicsCommandList = unsafe {
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocators[0], None)
        }
        .map_err(|e| HalError::Backend(format!("CreateCommandList: {e}")))?;
        unsafe { cmd_list.Close() }.map_err(|e| HalError::Backend(format!("Close: {e}")))?;

        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map_err(|e| HalError::Backend(format!("CreateFence: {e}")))?;
        let event = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| HalError::Backend(format!("CreateEventW: {e}")))?;

        let mut renderer = Self {
            adapter,
            device,
            queue,
            swapchain,
            rtv_heap,
            rtv_stride,
            backbuffers: Vec::new(),
            allocators,
            cmd_list,
            fence,
            fence_values: vec![0; buffer_count as usize],
            next_fence: 1,
            event,
            gpu_name,
            width,
            height,
            buffer_count,
            vsync: desc.vsync,
            frame_index: 0,
        };
        renderer.create_rtvs()?;
        Ok(renderer)
    }

    fn create_rtvs(&mut self) -> Result<(), HalError> {
        self.backbuffers.clear();
        let base = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        for i in 0..self.buffer_count {
            let buf: ID3D12Resource = unsafe { self.swapchain.GetBuffer(i) }
                .map_err(|e| HalError::Backend(format!("SwapChain::GetBuffer({i}): {e}")))?;
            let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: base + (i as usize) * self.rtv_stride,
            };
            unsafe { self.device.CreateRenderTargetView(&buf, None, handle) };
            self.backbuffers.push(buf);
        }
        Ok(())
    }

    fn wait_for_fence(&self, target: u64) -> Result<(), HalError> {
        if target == 0 {
            return Ok(());
        }
        let completed = unsafe { self.fence.GetCompletedValue() };
        if completed == u64::MAX {
            return Err(HalError::DeviceLost {
                fence_value: target,
            });
        }
        if completed < target {
            unsafe {
                self.fence
                    .SetEventOnCompletion(target, self.event)
                    .map_err(|e| HalError::Backend(format!("SetEventOnCompletion: {e}")))?;
                WaitForSingleObject(self.event, 5000);
            }
        }
        Ok(())
    }

    unsafe fn record_transition(
        cmd_list: &ID3D12GraphicsCommandList,
        resource: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) {
        let mut barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        unsafe {
            cmd_list.ResourceBarrier(std::slice::from_ref(&barrier));
            // Release the cloned COM refcount inside ManuallyDrop so ResizeBuffers sees 0 refs.
            std::mem::ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
            std::mem::ManuallyDrop::drop(&mut barrier.Anonymous.Transition);
        }
    }
}

impl Drop for D3D12SwapchainRenderer {
    fn drop(&mut self) {
        let _ = self.wait_idle();
        self.backbuffers.clear();
        if !self.event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

impl GfxSwapchain for D3D12SwapchainRenderer {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn buffer_count(&self) -> u32 {
        self.buffer_count
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        self.wait_idle()?;
        self.backbuffers.clear();
        unsafe {
            self.swapchain
                .ResizeBuffers(
                    self.buffer_count,
                    w,
                    h,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|e| HalError::Backend(format!("ResizeBuffers({w}x{h}): {e}")))?;
        }
        self.width = w;
        self.height = h;
        self.fence_values.fill(0);
        self.create_rtvs()?;
        Ok(())
    }
}

impl GfxRenderer for D3D12SwapchainRenderer {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::D3D12
    }

    fn gpu_name(&self) -> &str {
        &self.gpu_name
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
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

    fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        GfxSwapchain::resize(self, width, height)
    }

    fn render_clear_frame(&mut self, clear_color: [f32; 4]) -> Result<FramePresentReport, HalError> {
        let t0 = Instant::now();
        let idx = unsafe { self.swapchain.GetCurrentBackBufferIndex() } as usize;
        self.wait_for_fence(self.fence_values[idx])?;

        let base = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: base + idx * self.rtv_stride,
        };

        unsafe {
            self.allocators[idx]
                .Reset()
                .map_err(|e| HalError::Backend(format!("Allocator::Reset: {e}")))?;
            self.cmd_list
                .Reset(&self.allocators[idx], None)
                .map_err(|e| HalError::Backend(format!("CommandList::Reset: {e}")))?;

            Self::record_transition(
                &self.cmd_list,
                &self.backbuffers[idx],
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            self.cmd_list.ClearRenderTargetView(rtv, &clear_color, None);
            Self::record_transition(
                &self.cmd_list,
                &self.backbuffers[idx],
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            );

            self.cmd_list
                .Close()
                .map_err(|e| HalError::Backend(format!("CommandList::Close: {e}")))?;
            let lists = [Some(self.cmd_list.cast::<ID3D12CommandList>().unwrap())];
            self.queue.ExecuteCommandLists(&lists);
        }

        let sync = if self.vsync { 1 } else { 0 };
        let hr = unsafe { self.swapchain.Present(sync, DXGI_PRESENT(0)) };
        if hr.is_err() {
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                return Err(HalError::DeviceLost {
                    fence_value: self.next_fence,
                });
            }
            return Err(HalError::Backend(format!("SwapChain::Present: {hr:?}")));
        }

        let sig = self.next_fence;
        self.next_fence += 1;
        unsafe {
            self.queue
                .Signal(&self.fence, sig)
                .map_err(|e| HalError::Backend(format!("Queue::Signal: {e}")))?;
        }
        self.fence_values[idx] = sig;
        self.frame_index += 1;

        Ok(FramePresentReport {
            frame_index: self.frame_index,
            backend: BackendKind::D3D12,
            gpu_name: self.gpu_name.clone(),
            width: self.width,
            height: self.height,
            frame_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn wait_idle(&mut self) -> Result<(), HalError> {
        let sig = self.next_fence;
        self.next_fence += 1;
        unsafe {
            self.queue
                .Signal(&self.fence, sig)
                .map_err(|e| HalError::Backend(format!("Queue::Signal(idle): {e}")))?;
        }
        self.wait_for_fence(sig)
    }
}
