//! XUMA Vulkan 1.3 Backend (`xuma-backend-vulkan`).
//!
//! Dynamically loads `vulkan-1.dll` (zero static Vulkan SDK link dependency) and implements:
//! - [`xuma_hal::GfxDevice`] over Vulkan 1.3
//! - Real `VK_EXT_memory_budget` (`vkGetPhysicalDeviceMemoryProperties2`)
//! - Core Vulkan 1.2 Timeline Semaphores (`VK_SEMAPHORE_TYPE_TIMELINE`)
//! - Dedicated DMA Transfer Queue + Graphics Queue
//! - `DEVICE_LOCAL`, `DEVICE_LOCAL | HOST_VISIBLE` (ReBAR), `HOST_VISIBLE | HOST_COHERENT`,
//!   and `HOST_VISIBLE | HOST_CACHED` buffer allocations
//! - Identical `bench_transfer` harness for fair A/B comparison with `xuma-backend-d3d12`

#![cfg(windows)]

pub mod compute;
pub mod raster3d;
pub mod rt;
pub mod rt_render;
pub mod sparse;
pub mod spirv_gfx;
pub mod spirv_rt;
pub mod swapchain;
pub mod sync2;

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use xuma_hal::{
    BackendKind, BufferId, FenceId, GfxCapabilities, GfxDevice, HalError, MemoryBudgetInfo,
    MemoryTier, ResourceKind, TransferRoute, UploadTicket,
};
use xuma_telemetry::{FrameTimeRecorder, FrameTimeStats};

pub(crate) type VkResult = i32;
type VkBool32 = u32;
pub(crate) type VkDeviceSize = u64;
type VkInstance = *mut c_void;
type VkPhysicalDevice = *mut c_void;
pub(crate) type VkDevice = *mut c_void;
pub(crate) type VkQueue = *mut c_void;
pub(crate) type VkCommandBuffer = *mut c_void;
pub(crate) type VkBuffer = u64;
pub(crate) type VkDeviceMemory = u64;
pub(crate) type VkSemaphore = u64;
pub(crate) type VkCommandPool = u64;
type PfnVoidFunction = unsafe extern "system" fn();

pub(crate) const VK_SUCCESS: VkResult = 0;
const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
pub(crate) const VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO: u32 = 2;
pub(crate) const VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO: u32 = 3;
pub(crate) const VK_STRUCTURE_TYPE_SUBMIT_INFO: u32 = 4;
pub(crate) const VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO: u32 = 5;
pub(crate) const VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO: u32 = 9;
pub(crate) const VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO: u32 = 12;
pub(crate) const VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO: u32 = 39;
pub(crate) const VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO: u32 = 40;
pub(crate) const VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO: u32 = 42;
const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2: u32 = 1000059006;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES: u32 = 1000207000;
pub(crate) const VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO: u32 = 1000207002;
pub(crate) const VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO: u32 = 1000207003;
pub(crate) const VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO: u32 = 1000207004;
const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT: u32 = 1000237000;

pub(crate) const VK_SEMAPHORE_TYPE_TIMELINE: u32 = 1;
const VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: u32 = 2;
const VK_QUEUE_GRAPHICS_BIT: u32 = 0x1;
const VK_QUEUE_COMPUTE_BIT: u32 = 0x2;
const VK_QUEUE_TRANSFER_BIT: u32 = 0x4;
const VK_QUEUE_SPARSE_BINDING_BIT: u32 = 0x8;

pub(crate) const VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 0x1;
pub(crate) const VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT: u32 = 0x2;
pub(crate) const VK_MEMORY_PROPERTY_HOST_COHERENT_BIT: u32 = 0x4;
const VK_MEMORY_PROPERTY_HOST_CACHED_BIT: u32 = 0x8;
const VK_MEMORY_HEAP_DEVICE_LOCAL_BIT: u32 = 0x1;

const VK_BUFFER_USAGE_TRANSFER_SRC_BIT: u32 = 0x1;
const VK_BUFFER_USAGE_TRANSFER_DST_BIT: u32 = 0x2;
const VK_BUFFER_USAGE_STORAGE_BUFFER_BIT: u32 = 0x20;
pub(crate) const VK_SHARING_MODE_EXCLUSIVE: u32 = 0;
pub(crate) const VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT: u32 = 0x2;
pub(crate) const VK_COMMAND_BUFFER_LEVEL_PRIMARY: u32 = 0;
pub(crate) const VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT: u32 = 0x1;

#[repr(C)]
struct VkApplicationInfo {
    s_type: u32,
    p_next: *const c_void,
    p_application_name: *const c_char,
    application_version: u32,
    p_engine_name: *const c_char,
    engine_version: u32,
    api_version: u32,
}

#[repr(C)]
struct VkInstanceCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    p_application_info: *const VkApplicationInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
}

#[repr(C)]
struct VkPhysicalDeviceProperties {
    api_version: u32,
    driver_version: u32,
    vendor_id: u32,
    device_id: u32,
    device_type: u32,
    device_name: [c_char; 256],
    pipeline_cache_uuid: [u8; 16],
    _rest: [u8; 1024],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkMemoryType {
    property_flags: u32,
    heap_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkMemoryHeap {
    size: u64,
    flags: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkPhysicalDeviceMemoryProperties {
    memory_type_count: u32,
    memory_types: [VkMemoryType; 32],
    memory_heap_count: u32,
    memory_heaps: [VkMemoryHeap; 16],
}
const _: () = assert!(std::mem::offset_of!(VkPhysicalDeviceMemoryProperties, memory_heaps) == 264);

#[repr(C)]
struct VkPhysicalDeviceMemoryBudgetPropertiesEXT {
    s_type: u32,
    p_next: *mut c_void,
    heap_budget: [VkDeviceSize; 16],
    heap_usage: [VkDeviceSize; 16],
}

#[repr(C)]
struct VkPhysicalDeviceMemoryProperties2 {
    s_type: u32,
    p_next: *mut c_void,
    memory_properties: VkPhysicalDeviceMemoryProperties,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkExtent3D {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkQueueFamilyProperties {
    queue_flags: u32,
    queue_count: u32,
    timestamp_valid_bits: u32,
    min_image_transfer_granularity: VkExtent3D,
}

#[repr(C)]
pub(crate) struct VkDeviceQueueCreateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) queue_family_index: u32,
    pub(crate) queue_count: u32,
    pub(crate) p_queue_priorities: *const f32,
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceTimelineSemaphoreFeatures {
    pub(crate) s_type: u32,
    pub(crate) p_next: *mut c_void,
    pub(crate) timeline_semaphore: VkBool32,
}

#[repr(C)]
pub(crate) struct VkDeviceCreateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) queue_create_info_count: u32,
    pub(crate) p_queue_create_infos: *const VkDeviceQueueCreateInfo,
    pub(crate) enabled_layer_count: u32,
    pub(crate) pp_enabled_layer_names: *const *const c_char,
    pub(crate) enabled_extension_count: u32,
    pub(crate) pp_enabled_extension_names: *const *const c_char,
    pub(crate) p_enabled_features: *const c_void,
}

#[repr(C)]
pub(crate) struct VkBufferCreateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) size: VkDeviceSize,
    pub(crate) usage: u32,
    pub(crate) sharing_mode: u32,
    pub(crate) queue_family_index_count: u32,
    pub(crate) p_queue_family_indices: *const u32,
}

#[repr(C)]
pub(crate) struct VkMemoryRequirements {
    pub(crate) size: VkDeviceSize,
    pub(crate) alignment: VkDeviceSize,
    pub(crate) memory_type_bits: u32,
    pub(crate) _pad: u32,
}

#[repr(C)]
pub(crate) struct VkMemoryAllocateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) allocation_size: VkDeviceSize,
    pub(crate) memory_type_index: u32,
}

#[repr(C)]
pub(crate) struct VkSemaphoreTypeCreateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) semaphore_type: u32,
    pub(crate) initial_value: u64,
}

#[repr(C)]
pub(crate) struct VkSemaphoreCreateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
}

#[repr(C)]
pub(crate) struct VkSemaphoreWaitInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) semaphore_count: u32,
    pub(crate) p_semaphores: *const VkSemaphore,
    pub(crate) p_values: *const u64,
}

#[repr(C)]
pub(crate) struct VkCommandPoolCreateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) queue_family_index: u32,
}

#[repr(C)]
pub(crate) struct VkCommandBufferAllocateInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) command_pool: VkCommandPool,
    pub(crate) level: u32,
    pub(crate) command_buffer_count: u32,
}

#[repr(C)]
pub(crate) struct VkCommandBufferBeginInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) flags: u32,
    pub(crate) p_inheritance_info: *const c_void,
}

#[repr(C)]
pub(crate) struct VkBufferCopy {
    pub(crate) src_offset: VkDeviceSize,
    pub(crate) dst_offset: VkDeviceSize,
    pub(crate) size: VkDeviceSize,
}

#[repr(C)]
pub(crate) struct VkTimelineSemaphoreSubmitInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) wait_semaphore_value_count: u32,
    pub(crate) p_wait_semaphore_values: *const u64,
    pub(crate) signal_semaphore_value_count: u32,
    pub(crate) p_signal_semaphore_values: *const u64,
}

#[repr(C)]
pub(crate) struct VkSubmitInfo {
    pub(crate) s_type: u32,
    pub(crate) p_next: *const c_void,
    pub(crate) wait_semaphore_count: u32,
    pub(crate) p_wait_semaphores: *const VkSemaphore,
    pub(crate) p_wait_dst_stage_mask: *const u32,
    pub(crate) command_buffer_count: u32,
    pub(crate) p_command_buffers: *const VkCommandBuffer,
    pub(crate) signal_semaphore_count: u32,
    pub(crate) p_signal_semaphores: *const VkSemaphore,
}

type PfnGetInstanceProcAddr =
    unsafe extern "system" fn(VkInstance, *const c_char) -> Option<PfnVoidFunction>;
type PfnGetDeviceProcAddr =
    unsafe extern "system" fn(VkDevice, *const c_char) -> Option<PfnVoidFunction>;
type PfnCreateInstance =
    unsafe extern "system" fn(*const VkInstanceCreateInfo, *const c_void, *mut VkInstance) -> VkResult;
type PfnDestroyInstance = unsafe extern "system" fn(VkInstance, *const c_void);
type PfnEnumeratePhysicalDevices =
    unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> VkResult;
type PfnGetPhysicalDeviceProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties);
type PfnGetPhysicalDeviceMemoryProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties);
type PfnGetPhysicalDeviceMemoryProperties2 =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties2);
type PfnGetPhysicalDeviceQueueFamilyProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut u32, *mut VkQueueFamilyProperties);
pub(crate) type PfnCreateDevice = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const VkDeviceCreateInfo,
    *const c_void,
    *mut VkDevice,
) -> VkResult;
type PfnDestroyDevice = unsafe extern "system" fn(VkDevice, *const c_void);
type PfnDeviceWaitIdle = unsafe extern "system" fn(VkDevice) -> VkResult;
pub(crate) type PfnGetDeviceQueue = unsafe extern "system" fn(VkDevice, u32, u32, *mut VkQueue);
type PfnCreateBuffer = unsafe extern "system" fn(
    VkDevice,
    *const VkBufferCreateInfo,
    *const c_void,
    *mut VkBuffer,
) -> VkResult;
type PfnDestroyBuffer = unsafe extern "system" fn(VkDevice, VkBuffer, *const c_void);
type PfnGetBufferMemoryRequirements =
    unsafe extern "system" fn(VkDevice, VkBuffer, *mut VkMemoryRequirements);
type PfnAllocateMemory = unsafe extern "system" fn(
    VkDevice,
    *const VkMemoryAllocateInfo,
    *const c_void,
    *mut VkDeviceMemory,
) -> VkResult;
type PfnFreeMemory = unsafe extern "system" fn(VkDevice, VkDeviceMemory, *const c_void);
type PfnBindBufferMemory =
    unsafe extern "system" fn(VkDevice, VkBuffer, VkDeviceMemory, VkDeviceSize) -> VkResult;
type PfnMapMemory = unsafe extern "system" fn(
    VkDevice,
    VkDeviceMemory,
    VkDeviceSize,
    VkDeviceSize,
    u32,
    *mut *mut c_void,
) -> VkResult;
type PfnUnmapMemory = unsafe extern "system" fn(VkDevice, VkDeviceMemory);
type PfnCreateSemaphore = unsafe extern "system" fn(
    VkDevice,
    *const VkSemaphoreCreateInfo,
    *const c_void,
    *mut VkSemaphore,
) -> VkResult;
type PfnDestroySemaphore = unsafe extern "system" fn(VkDevice, VkSemaphore, *const c_void);
type PfnGetSemaphoreCounterValue =
    unsafe extern "system" fn(VkDevice, VkSemaphore, *mut u64) -> VkResult;
type PfnWaitSemaphores =
    unsafe extern "system" fn(VkDevice, *const VkSemaphoreWaitInfo, u64) -> VkResult;
type PfnCreateCommandPool = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandPoolCreateInfo,
    *const c_void,
    *mut VkCommandPool,
) -> VkResult;
type PfnDestroyCommandPool = unsafe extern "system" fn(VkDevice, VkCommandPool, *const c_void);
type PfnAllocateCommandBuffers = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandBufferAllocateInfo,
    *mut VkCommandBuffer,
) -> VkResult;
type PfnResetCommandBuffer = unsafe extern "system" fn(VkCommandBuffer, u32) -> VkResult;
type PfnBeginCommandBuffer =
    unsafe extern "system" fn(VkCommandBuffer, *const VkCommandBufferBeginInfo) -> VkResult;
type PfnEndCommandBuffer = unsafe extern "system" fn(VkCommandBuffer) -> VkResult;
type PfnCmdCopyBuffer =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, VkBuffer, u32, *const VkBufferCopy);
type PfnQueueSubmit =
    unsafe extern "system" fn(VkQueue, u32, *const VkSubmitInfo, u64) -> VkResult;

/// Measured transfer benchmark result for Vulkan.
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

/// Phase F3 A/B transfer benchmark report comparing full-buffer copies vs
/// 64-byte coalesced dirty ranges over `AsyncCopyQueue` and `GpuUploadHeap` (ReBAR).
#[derive(Clone, Debug)]
pub struct CoalescedBenchReport {
    pub backend: BackendKind,
    pub route: TransferRoute,
    pub full_buffer_bytes: u64,
    pub dirty_bytes_uploaded: u64,
    pub region_count: usize,
    pub avg_cpu_submit_ms: f64,
    pub avg_total_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub pcie_bytes_saved_pct: f64,
    pub verified_exact: bool,
}

/// Phase 2 CPU/GPU Decoupling N-in-flight multi-frame ring transfer benchmark report.
#[derive(Clone, Debug)]
pub struct DecoupledRingBenchReport {
    pub backend: BackendKind,
    pub in_flight_slots: usize,
    pub frames: usize,
    pub payload_bytes: u64,
    pub avg_cpu_submit_ms: f64,
    pub avg_cpu_wait_ms: f64,
    pub avg_frame_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub one_pct_low_fps: f64,
    pub throughput_gb_s: f64,
    pub dedicated_copy_queue: bool,
    pub verified_exact: bool,
}

pub(crate) struct VkBufferAlloc {
    pub(crate) buffer: VkBuffer,
    pub(crate) memory: VkDeviceMemory,
}

pub(crate) struct VkFns {
    destroy_instance: PfnDestroyInstance,
    get_mem_props2: Option<PfnGetPhysicalDeviceMemoryProperties2>,
    pub(crate) destroy_device: PfnDestroyDevice,
    pub(crate) device_wait_idle: PfnDeviceWaitIdle,
    pub(crate) create_buffer: PfnCreateBuffer,
    pub(crate) destroy_buffer: PfnDestroyBuffer,
    pub(crate) get_buf_reqs: PfnGetBufferMemoryRequirements,
    pub(crate) alloc_mem: PfnAllocateMemory,
    pub(crate) free_mem: PfnFreeMemory,
    pub(crate) bind_buf_mem: PfnBindBufferMemory,
    pub(crate) map_mem: PfnMapMemory,
    pub(crate) unmap_mem: PfnUnmapMemory,
    pub(crate) create_sem: PfnCreateSemaphore,
    pub(crate) destroy_sem: PfnDestroySemaphore,
    get_sem_val: PfnGetSemaphoreCounterValue,
    pub(crate) wait_sems: PfnWaitSemaphores,
    pub(crate) create_pool: PfnCreateCommandPool,
    pub(crate) destroy_pool: PfnDestroyCommandPool,
    pub(crate) alloc_cmds: PfnAllocateCommandBuffers,
    pub(crate) reset_cmd: PfnResetCommandBuffer,
    pub(crate) begin_cmd: PfnBeginCommandBuffer,
    pub(crate) end_cmd: PfnEndCommandBuffer,
    pub(crate) cmd_copy: PfnCmdCopyBuffer,
    pub(crate) queue_submit: PfnQueueSubmit,
    pub(crate) cmd_pipeline_barrier2: Option<sync2::PfnCmdPipelineBarrier2>,
}

struct VkTransferRing {
    staging: VkBufferAlloc,
    staging_ptr: *mut u8,
    readback: VkBufferAlloc,
    readback_ptr: *mut u8,
    cap: u64,
    pool: VkCommandPool,
    cmd: VkCommandBuffer,
    sem: VkSemaphore,
    sem_val: u64,
}

unsafe impl Send for VkTransferRing {}

struct VkAsyncSlot {
    staging: VkBufferAlloc,
    staging_ptr: *mut u8,
    cap: u64,
    pool: VkCommandPool,
    cmd: VkCommandBuffer,
    fence: u64,
}

struct VkAsyncUploadRing {
    slots: Vec<VkAsyncSlot>,
    next_slot: usize,
    sem: VkSemaphore,
    next_val: u64,
}

unsafe impl Send for VkAsyncUploadRing {}

pub struct VulkanDevice {
    lib: *mut c_void,
    pub(crate) instance: VkInstance,
    pub(crate) phys: VkPhysicalDevice,
    pub(crate) device: VkDevice,
    pub(crate) get_inst_proc: PfnGetInstanceProcAddr,
    pub(crate) get_dev_proc: PfnGetDeviceProcAddr,
    pub(crate) gfx_family: u32,
    pub(crate) gfx_queue: VkQueue,
    pub(crate) dma_family: u32,
    pub(crate) dma_queue: VkQueue,
    pub(crate) compute_family: u32,
    pub(crate) compute_queue: VkQueue,
    pub(crate) sparse_family: u32,
    pub(crate) sparse_queue: VkQueue,
    sync2_enabled: bool,
    mem_props: VkPhysicalDeviceMemoryProperties,
    pub(crate) caps: GfxCapabilities,
    device_name: String,
    pub(crate) fns: VkFns,
    next_id: AtomicU64,
    buffers: Mutex<HashMap<u64, VkBufferAlloc>>,
    semaphores: Mutex<HashMap<u64, VkSemaphore>>,
    xfer: Mutex<Option<VkTransferRing>>,
    async_ring: Mutex<Option<VkAsyncUploadRing>>,
}

// SAFETY: Vulkan handles are synchronized via internal Mutexes and destroyed in reverse acquisition order on Drop.
unsafe impl Send for VulkanDevice {}
unsafe impl Sync for VulkanDevice {}

impl Drop for VulkanDevice {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
        }
        if let Ok(mut ar) = self.async_ring.lock() {
            if let Some(ring) = ar.take() {
                unsafe {
                    for s in ring.slots {
                        (self.fns.destroy_pool)(self.device, s.pool, null());
                        (self.fns.unmap_mem)(self.device, s.staging.memory);
                        (self.fns.destroy_buffer)(self.device, s.staging.buffer, null());
                        (self.fns.free_mem)(self.device, s.staging.memory, null());
                    }
                    (self.fns.destroy_sem)(self.device, ring.sem, null());
                }
            }
        }
        if let Ok(mut x) = self.xfer.lock() {
            if let Some(ring) = x.take() {
                unsafe {
                    (self.fns.destroy_pool)(self.device, ring.pool, null());
                    (self.fns.destroy_sem)(self.device, ring.sem, null());
                    (self.fns.unmap_mem)(self.device, ring.staging.memory);
                    (self.fns.destroy_buffer)(self.device, ring.staging.buffer, null());
                    (self.fns.free_mem)(self.device, ring.staging.memory, null());
                    (self.fns.unmap_mem)(self.device, ring.readback.memory);
                    (self.fns.destroy_buffer)(self.device, ring.readback.buffer, null());
                    (self.fns.free_mem)(self.device, ring.readback.memory, null());
                }
            }
        }
        if let Ok(mut b) = self.buffers.lock() {
            for (_, alloc) in b.drain() {
                unsafe {
                    (self.fns.destroy_buffer)(self.device, alloc.buffer, null());
                    (self.fns.free_mem)(self.device, alloc.memory, null());
                }
            }
        }
        if let Ok(mut s) = self.semaphores.lock() {
            for (_, sem) in s.drain() {
                unsafe {
                    (self.fns.destroy_sem)(self.device, sem, null());
                }
            }
        }
        unsafe {
            (self.fns.destroy_device)(self.device, null());
            (self.fns.destroy_instance)(self.instance, null());
            FreeLibrary(self.lib);
        }
    }
}

pub(crate) unsafe fn load_inst_fn<T>(
    get_proc: PfnGetInstanceProcAddr,
    inst: VkInstance,
    name: &'static CStr,
) -> Result<T, HalError> {
    let f = unsafe { get_proc(inst, name.as_ptr()) }
        .ok_or_else(|| HalError::Backend(format!("missing Vulkan fn {:?}", name)))?;
    Ok(unsafe { std::mem::transmute_copy(&f) })
}

pub(crate) unsafe fn load_dev_fn<T>(
    get_proc: PfnGetDeviceProcAddr,
    dev: VkDevice,
    name: &'static CStr,
) -> Result<T, HalError> {
    let f = unsafe { get_proc(dev, name.as_ptr()) }
        .ok_or_else(|| HalError::Backend(format!("missing Vulkan device fn {:?}", name)))?;
    Ok(unsafe { std::mem::transmute_copy(&f) })
}

impl VulkanDevice {
    pub fn new() -> Result<Self, HalError> {
        let dll: Vec<u16> = "vulkan-1.dll\0".encode_utf16().collect();
        let lib = unsafe { LoadLibraryW(dll.as_ptr()) };
        if lib.is_null() {
            return Err(HalError::BackendUnavailable(BackendKind::Vulkan));
        }

        let raw_gipa = unsafe { GetProcAddress(lib, c"vkGetInstanceProcAddr".as_ptr().cast()) }
            .ok_or(HalError::BackendUnavailable(BackendKind::Vulkan))?;
        let get_inst_proc: PfnGetInstanceProcAddr = unsafe { std::mem::transmute(raw_gipa) };

        let create_inst: PfnCreateInstance =
            unsafe { load_inst_fn(get_inst_proc, null_mut(), c"vkCreateInstance") }?;

        let app_info = VkApplicationInfo {
            s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
            p_next: null(),
            p_application_name: c"xuma-engine".as_ptr(),
            application_version: 1,
            p_engine_name: c"XUMA".as_ptr(),
            engine_version: 1,
            api_version: (1 << 22) | (3 << 12),
        };
        let inst_ci = VkInstanceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            p_application_info: &app_info,
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: 0,
            pp_enabled_extension_names: null(),
        };

        let mut instance: VkInstance = null_mut();
        let res = unsafe { create_inst(&inst_ci, null(), &mut instance) };
        if res != VK_SUCCESS || instance.is_null() {
            unsafe { FreeLibrary(lib) };
            return Err(HalError::Backend(format!("vkCreateInstance: {res}")));
        }

        let destroy_instance: PfnDestroyInstance =
            unsafe { load_inst_fn(get_inst_proc, instance, c"vkDestroyInstance") }?;
        let enum_devs: PfnEnumeratePhysicalDevices =
            unsafe { load_inst_fn(get_inst_proc, instance, c"vkEnumeratePhysicalDevices") }?;
        let get_props: PfnGetPhysicalDeviceProperties =
            unsafe { load_inst_fn(get_inst_proc, instance, c"vkGetPhysicalDeviceProperties") }?;
        let get_mem: PfnGetPhysicalDeviceMemoryProperties = unsafe {
            load_inst_fn(
                get_inst_proc,
                instance,
                c"vkGetPhysicalDeviceMemoryProperties",
            )
        }?;
        let get_mem_props2: Option<PfnGetPhysicalDeviceMemoryProperties2> = unsafe {
            get_inst_proc(instance, c"vkGetPhysicalDeviceMemoryProperties2".as_ptr())
                .map(|f| std::mem::transmute(f))
        };
        let get_queues: PfnGetPhysicalDeviceQueueFamilyProperties = unsafe {
            load_inst_fn(
                get_inst_proc,
                instance,
                c"vkGetPhysicalDeviceQueueFamilyProperties",
            )
        }?;
        let create_dev: PfnCreateDevice =
            unsafe { load_inst_fn(get_inst_proc, instance, c"vkCreateDevice") }?;
        let get_dev_proc: PfnGetDeviceProcAddr =
            unsafe { load_inst_fn(get_inst_proc, instance, c"vkGetDeviceProcAddr") }?;

        let mut count = 0u32;
        unsafe { enum_devs(instance, &mut count, null_mut()) };
        if count == 0 {
            unsafe {
                destroy_instance(instance, null());
                FreeLibrary(lib);
            }
            return Err(HalError::BackendUnavailable(BackendKind::Vulkan));
        }
        let mut devs = vec![null_mut(); count as usize];
        unsafe { enum_devs(instance, &mut count, devs.as_mut_ptr()) };

        // Pick best discrete GPU with most dedicated VRAM.
        let mut best: Option<(
            VkPhysicalDevice,
            VkPhysicalDeviceProperties,
            VkPhysicalDeviceMemoryProperties,
            u64,
        )> = None;
        for d in devs {
            let mut p: VkPhysicalDeviceProperties = unsafe { std::mem::zeroed() };
            let mut m: VkPhysicalDeviceMemoryProperties = unsafe { std::mem::zeroed() };
            unsafe {
                get_props(d, &mut p);
                get_mem(d, &mut m);
            }
            let vram = (0..m.memory_heap_count.min(16) as usize)
                .filter(|&i| (m.memory_heaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) != 0)
                .map(|i| m.memory_heaps[i].size)
                .max()
                .unwrap_or(0);
            let better = match &best {
                None => true,
                Some((_, prev_p, _, prev_v)) => {
                    let c = p.device_type == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
                    let pr = prev_p.device_type == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
                    (c && !pr) || (c == pr && vram > *prev_v)
                }
            };
            if better {
                best = Some((d, p, m, vram));
            }
        }

        let (phys, props, mem_props, dedicated_vram_bytes) =
            best.ok_or(HalError::BackendUnavailable(BackendKind::Vulkan))?;
        let device_name = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }
            .to_string_lossy()
            .into_owned();

        let mut q_count = 0u32;
        unsafe { get_queues(phys, &mut q_count, null_mut()) };
        let mut q_props = vec![
            VkQueueFamilyProperties {
                queue_flags: 0,
                queue_count: 0,
                timestamp_valid_bits: 0,
                min_image_transfer_granularity: VkExtent3D {
                    width: 0,
                    height: 0,
                    depth: 0,
                },
            };
            q_count as usize
        ];
        unsafe { get_queues(phys, &mut q_count, q_props.as_mut_ptr()) };

        let gfx_family = q_props
            .iter()
            .position(|q| (q.queue_flags & VK_QUEUE_GRAPHICS_BIT) != 0)
            .ok_or_else(|| HalError::Backend("no Vulkan graphics queue".to_string()))?
            as u32;

        // Prefer a dedicated DMA transfer queue family (TRANSFER without GRAPHICS or COMPUTE).
        let dma_family = q_props
            .iter()
            .position(|q| {
                (q.queue_flags & VK_QUEUE_TRANSFER_BIT) != 0
                    && (q.queue_flags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) == 0
            })
            .map(|i| i as u32)
            .unwrap_or(gfx_family);

        // Prefer a dedicated Async Compute queue family (COMPUTE without GRAPHICS).
        let compute_family = q_props
            .iter()
            .position(|q| {
                (q.queue_flags & VK_QUEUE_COMPUTE_BIT) != 0
                    && (q.queue_flags & VK_QUEUE_GRAPHICS_BIT) == 0
            })
            .map(|i| i as u32)
            .unwrap_or(gfx_family);

        // Prefer a non-graphics queue family capable of SPARSE_BINDING + TRANSFER so sparse
        // virtual-page binds run asynchronously without stalling the graphics queue.
        let sparse_family = q_props
            .iter()
            .position(|q| {
                (q.queue_flags & VK_QUEUE_SPARSE_BINDING_BIT) != 0
                    && (q.queue_flags & VK_QUEUE_TRANSFER_BIT) != 0
                    && (q.queue_flags & VK_QUEUE_GRAPHICS_BIT) == 0
            })
            .or_else(|| {
                q_props
                    .iter()
                    .position(|q| (q.queue_flags & VK_QUEUE_SPARSE_BINDING_BIT) != 0)
            })
            .map(|i| i as u32)
            .unwrap_or(gfx_family);

        let prio = 1.0f32;
        let mut q_cis = vec![VkDeviceQueueCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            queue_family_index: gfx_family,
            queue_count: 1,
            p_queue_priorities: &prio,
        }];
        if dma_family != gfx_family {
            q_cis.push(VkDeviceQueueCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                queue_family_index: dma_family,
                queue_count: 1,
                p_queue_priorities: &prio,
            });
        }
        if compute_family != gfx_family && compute_family != dma_family {
            q_cis.push(VkDeviceQueueCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                queue_family_index: compute_family,
                queue_count: 1,
                p_queue_priorities: &prio,
            });
        }
        if sparse_family != gfx_family
            && sparse_family != dma_family
            && sparse_family != compute_family
        {
            q_cis.push(VkDeviceQueueCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                queue_family_index: sparse_family,
                queue_count: 1,
                p_queue_priorities: &prio,
            });
        }

        let mut sync2_feat = sync2::VkPhysicalDeviceSynchronization2Features {
            s_type: sync2::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SYNCHRONIZATION_2_FEATURES,
            p_next: null_mut(),
            synchronization2: 1,
        };
        let timeline_feat = VkPhysicalDeviceTimelineSemaphoreFeatures {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
            p_next: (&raw mut sync2_feat).cast(),
            timeline_semaphore: 1,
        };

        // Enable sparseBinding (field 44) & sparseResidencyImage2D (field 46) in VkPhysicalDeviceFeatures (55 VkBool32s).
        let mut enabled_features = [0u32; 55];
        enabled_features[44] = 1; // sparseBinding
        enabled_features[46] = 1; // sparseResidencyImage2D

        let mut dev_ci = VkDeviceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            p_next: (&raw const timeline_feat).cast(),
            flags: 0,
            queue_create_info_count: q_cis.len() as u32,
            p_queue_create_infos: q_cis.as_ptr(),
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: 0,
            pp_enabled_extension_names: null(),
            p_enabled_features: enabled_features.as_ptr().cast(),
        };

        let mut sync2_enabled = true;
        let mut device: VkDevice = null_mut();
        let mut res = unsafe { create_dev(phys, &dev_ci, null(), &mut device) };
        if res != VK_SUCCESS || device.is_null() {
            sync2_enabled = false;
            let timeline_only_feat = VkPhysicalDeviceTimelineSemaphoreFeatures {
                s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
                p_next: null_mut(),
                timeline_semaphore: 1,
            };
            dev_ci.p_next = (&raw const timeline_only_feat).cast();
            device = null_mut();
            res = unsafe { create_dev(phys, &dev_ci, null(), &mut device) };
        }
        if res != VK_SUCCESS || device.is_null() {
            unsafe {
                destroy_instance(instance, null());
                FreeLibrary(lib);
            }
            return Err(HalError::Backend(format!("vkCreateDevice: {res}")));
        }

        let get_queue: PfnGetDeviceQueue =
            unsafe { load_dev_fn(get_dev_proc, device, c"vkGetDeviceQueue") }?;
        let mut gfx_queue: VkQueue = null_mut();
        let mut dma_queue: VkQueue = null_mut();
        let mut compute_queue: VkQueue = null_mut();
        let mut sparse_queue: VkQueue = null_mut();
        unsafe {
            get_queue(device, gfx_family, 0, &mut gfx_queue);
            if dma_family == gfx_family {
                dma_queue = gfx_queue;
            } else {
                get_queue(device, dma_family, 0, &mut dma_queue);
            }
            if compute_family == gfx_family {
                compute_queue = gfx_queue;
            } else if compute_family == dma_family {
                compute_queue = dma_queue;
            } else {
                get_queue(device, compute_family, 0, &mut compute_queue);
            }
            if sparse_family == gfx_family {
                sparse_queue = gfx_queue;
            } else if sparse_family == dma_family {
                sparse_queue = dma_queue;
            } else if sparse_family == compute_family {
                sparse_queue = compute_queue;
            } else {
                get_queue(device, sparse_family, 0, &mut sparse_queue);
            }
        }

        let cmd_pipeline_barrier2 = if sync2_enabled {
            unsafe {
                load_dev_fn(get_dev_proc, device, c"vkCmdPipelineBarrier2")
                    .ok()
                    .or_else(|| load_dev_fn(get_dev_proc, device, c"vkCmdPipelineBarrier2KHR").ok())
            }
        } else {
            None
        };
        sync2_enabled = sync2_enabled && cmd_pipeline_barrier2.is_some();

        let fns = VkFns {
            destroy_instance,
            get_mem_props2,
            destroy_device: unsafe { load_dev_fn(get_dev_proc, device, c"vkDestroyDevice") }?,
            device_wait_idle: unsafe { load_dev_fn(get_dev_proc, device, c"vkDeviceWaitIdle") }?,
            create_buffer: unsafe { load_dev_fn(get_dev_proc, device, c"vkCreateBuffer") }?,
            destroy_buffer: unsafe { load_dev_fn(get_dev_proc, device, c"vkDestroyBuffer") }?,
            get_buf_reqs: unsafe {
                load_dev_fn(get_dev_proc, device, c"vkGetBufferMemoryRequirements")
            }?,
            alloc_mem: unsafe { load_dev_fn(get_dev_proc, device, c"vkAllocateMemory") }?,
            free_mem: unsafe { load_dev_fn(get_dev_proc, device, c"vkFreeMemory") }?,
            bind_buf_mem: unsafe { load_dev_fn(get_dev_proc, device, c"vkBindBufferMemory") }?,
            map_mem: unsafe { load_dev_fn(get_dev_proc, device, c"vkMapMemory") }?,
            unmap_mem: unsafe { load_dev_fn(get_dev_proc, device, c"vkUnmapMemory") }?,
            create_sem: unsafe { load_dev_fn(get_dev_proc, device, c"vkCreateSemaphore") }?,
            destroy_sem: unsafe { load_dev_fn(get_dev_proc, device, c"vkDestroySemaphore") }?,
            get_sem_val: unsafe {
                load_dev_fn(get_dev_proc, device, c"vkGetSemaphoreCounterValue")
            }?,
            wait_sems: unsafe { load_dev_fn(get_dev_proc, device, c"vkWaitSemaphores") }?,
            create_pool: unsafe { load_dev_fn(get_dev_proc, device, c"vkCreateCommandPool") }?,
            destroy_pool: unsafe { load_dev_fn(get_dev_proc, device, c"vkDestroyCommandPool") }?,
            alloc_cmds: unsafe { load_dev_fn(get_dev_proc, device, c"vkAllocateCommandBuffers") }?,
            reset_cmd: unsafe { load_dev_fn(get_dev_proc, device, c"vkResetCommandBuffer") }?,
            begin_cmd: unsafe { load_dev_fn(get_dev_proc, device, c"vkBeginCommandBuffer") }?,
            end_cmd: unsafe { load_dev_fn(get_dev_proc, device, c"vkEndCommandBuffer") }?,
            cmd_copy: unsafe { load_dev_fn(get_dev_proc, device, c"vkCmdCopyBuffer") }?,
            queue_submit: unsafe { load_dev_fn(get_dev_proc, device, c"vkQueueSubmit") }?,
            cmd_pipeline_barrier2,
        };

        let mut rebar_heap_bytes = 0u64;
        for i in 0..mem_props.memory_type_count.min(32) as usize {
            let fl = mem_props.memory_types[i].property_flags;
            if (fl & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT) != 0
                && (fl & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) != 0
            {
                let h = mem_props.memory_types[i].heap_index as usize;
                if h < mem_props.memory_heap_count.min(16) as usize {
                    rebar_heap_bytes = rebar_heap_bytes.max(mem_props.memory_heaps[h].size);
                }
            }
        }

        let caps = GfxCapabilities {
            backend: Some(BackendKind::Vulkan),
            gpu_upload_rebar: rebar_heap_bytes > (256 << 20),
            async_transfer_queue: dma_family != gfx_family,
            async_compute_queue: compute_family != gfx_family,
            sparse_resources: true,
            timeline_sync: true,
            bindless_descriptors: true,
            ray_tracing_hardware: false,
            dedicated_vram_bytes,
            rebar_heap_bytes,
        };

        Ok(Self {
            lib,
            instance,
            phys,
            device,
            get_inst_proc,
            get_dev_proc,
            gfx_family,
            gfx_queue,
            dma_family,
            dma_queue,
            compute_family,
            compute_queue,
            sparse_family,
            sparse_queue,
            sync2_enabled,
            mem_props,
            caps,
            device_name,
            fns,
            next_id: AtomicU64::new(1),
            buffers: Mutex::new(HashMap::new()),
            semaphores: Mutex::new(HashMap::new()),
            xfer: Mutex::new(None),
            async_ring: Mutex::new(None),
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn dedicated_dma_queue(&self) -> bool {
        self.dma_family != self.gfx_family
    }

    pub fn dedicated_compute_queue(&self) -> bool {
        self.compute_family != self.gfx_family
    }

    pub fn dedicated_sparse_queue(&self) -> bool {
        self.sparse_family != self.gfx_family
    }

    pub fn synchronization2_supported(&self) -> bool {
        self.sync2_enabled
    }

    pub(crate) fn create_timeline_semaphore(&self, initial_value: u64) -> Result<VkSemaphore, HalError> {
        let type_ci = VkSemaphoreTypeCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            p_next: null(),
            semaphore_type: VK_SEMAPHORE_TYPE_TIMELINE,
            initial_value,
        };
        let ci = VkSemaphoreCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            p_next: (&raw const type_ci).cast(),
            flags: 0,
        };
        let mut sem: VkSemaphore = 0;
        let res = unsafe { (self.fns.create_sem)(self.device, &ci, null(), &mut sem) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateSemaphore(timeline): {res}")));
        }
        Ok(sem)
    }

    pub(crate) fn wait_timeline_semaphore(
        &self,
        sem: VkSemaphore,
        value: u64,
        timeout_ns: u64,
    ) -> Result<(), HalError> {
        let wait_info = VkSemaphoreWaitInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
            p_next: null(),
            flags: 0,
            semaphore_count: 1,
            p_semaphores: &sem,
            p_values: &value,
        };
        let res = unsafe { (self.fns.wait_sems)(self.device, &wait_info, timeout_ns) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkWaitSemaphores({value}): {res}")));
        }
        Ok(())
    }

    pub(crate) fn find_memory_type(&self, type_bits: u32, required: u32, avoid: u32) -> Option<u32> {
        // First pass: exact match avoiding unwanted flags (e.g. avoid DEVICE_LOCAL for host staging).
        for i in 0..self.mem_props.memory_type_count.min(32) {
            if (type_bits & (1 << i)) != 0 {
                let fl = self.mem_props.memory_types[i as usize].property_flags;
                if (fl & required) == required && (fl & avoid) == 0 {
                    return Some(i);
                }
            }
        }
        // Fallback: relax `avoid`.
        for i in 0..self.mem_props.memory_type_count.min(32) {
            if (type_bits & (1 << i)) != 0 {
                let fl = self.mem_props.memory_types[i as usize].property_flags;
                if (fl & required) == required {
                    return Some(i);
                }
            }
        }
        None
    }

    pub(crate) fn alloc_raw_buffer(
        &self,
        size_bytes: u64,
        tier: MemoryTier,
    ) -> Result<VkBufferAlloc, HalError> {
        let bci = VkBufferCreateInfo {
            s_type: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            p_next: null(),
            flags: 0,
            size: size_bytes.max(256),
            usage: VK_BUFFER_USAGE_TRANSFER_SRC_BIT
                | VK_BUFFER_USAGE_TRANSFER_DST_BIT
                | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: null(),
        };
        let mut buffer: VkBuffer = 0;
        let res = unsafe { (self.fns.create_buffer)(self.device, &bci, null(), &mut buffer) };
        if res != VK_SUCCESS {
            return Err(HalError::OutOfMemory {
                requested: size_bytes,
                tier,
            });
        }

        let mut reqs = VkMemoryRequirements {
            size: 0,
            alignment: 0,
            memory_type_bits: 0,
            _pad: 0,
        };
        unsafe { (self.fns.get_buf_reqs)(self.device, buffer, &mut reqs) };

        let (required, avoid) = match tier {
            MemoryTier::LocalVram => (
                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT,
            ),
            MemoryTier::UploadReBar => (
                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
                    | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT
                    | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
                0,
            ),
            MemoryTier::HostStaging | MemoryTier::SystemBacking => (
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
            ),
            MemoryTier::HostReadback => (
                VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
            ),
        };

        let Some(mem_idx) = self.find_memory_type(reqs.memory_type_bits, required, avoid) else {
            unsafe { (self.fns.destroy_buffer)(self.device, buffer, null()) };
            return Err(HalError::OutOfMemory {
                requested: size_bytes,
                tier,
            });
        };

        let mai = VkMemoryAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            p_next: null(),
            allocation_size: reqs.size,
            memory_type_index: mem_idx,
        };
        let mut memory: VkDeviceMemory = 0;
        let res = unsafe { (self.fns.alloc_mem)(self.device, &mai, null(), &mut memory) };
        if res != VK_SUCCESS {
            unsafe { (self.fns.destroy_buffer)(self.device, buffer, null()) };
            return Err(HalError::OutOfMemory {
                requested: size_bytes,
                tier,
            });
        }

        let res = unsafe { (self.fns.bind_buf_mem)(self.device, buffer, memory, 0) };
        if res != VK_SUCCESS {
            unsafe {
                (self.fns.destroy_buffer)(self.device, buffer, null());
                (self.fns.free_mem)(self.device, memory, null());
            }
            return Err(HalError::Backend(format!("vkBindBufferMemory: {res}")));
        }

        Ok(VkBufferAlloc { buffer, memory })
    }

    pub(crate) fn create_timeline_sem(&self, initial: u64) -> Result<VkSemaphore, HalError> {
        let type_ci = VkSemaphoreTypeCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            p_next: null(),
            semaphore_type: VK_SEMAPHORE_TYPE_TIMELINE,
            initial_value: initial,
        };
        let sci = VkSemaphoreCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            p_next: (&raw const type_ci).cast(),
            flags: 0,
        };
        let mut sem: VkSemaphore = 0;
        let res = unsafe { (self.fns.create_sem)(self.device, &sci, null(), &mut sem) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateSemaphore: {res}")));
        }
        Ok(sem)
    }

    /// Runs a real CPU->VRAM transfer micro-benchmark on Vulkan using Timeline Semaphores.
    pub fn bench_transfer(
        &self,
        iterations: usize,
        payload_bytes: u64,
        route: TransferRoute,
    ) -> Result<TransferBenchResult, HalError> {
        let iterations = iterations.max(4);
        let host_payload = vec![0xA5u8; payload_bytes as usize];

        let (src_tier, q_family, queue) = match route {
            TransferRoute::ConventionalDirect => {
                (MemoryTier::HostStaging, self.gfx_family, self.gfx_queue)
            }
            TransferRoute::AsyncCopyQueue => {
                (MemoryTier::HostStaging, self.dma_family, self.dma_queue)
            }
            TransferRoute::GpuUploadHeap => {
                (MemoryTier::UploadReBar, self.dma_family, self.dma_queue)
            }
        };

        let src = self.alloc_raw_buffer(payload_bytes, src_tier)?;
        let dst = self.alloc_raw_buffer(payload_bytes, MemoryTier::LocalVram)?;

        let mut mapped_ptr: *mut c_void = null_mut();
        let res = unsafe {
            (self.fns.map_mem)(self.device, src.memory, 0, payload_bytes, 0, &mut mapped_ptr)
        };
        if res != VK_SUCCESS {
            unsafe {
                (self.fns.destroy_buffer)(self.device, src.buffer, null());
                (self.fns.free_mem)(self.device, src.memory, null());
                (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                (self.fns.free_mem)(self.device, dst.memory, null());
            }
            return Err(HalError::Backend(format!("vkMapMemory: {res}")));
        }

        let pool_ci = VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            p_next: null(),
            flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queue_family_index: q_family,
        };
        let mut pool: VkCommandPool = 0;
        let res = unsafe { (self.fns.create_pool)(self.device, &pool_ci, null(), &mut pool) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateCommandPool: {res}")));
        }

        let alloc_ci = VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: null(),
            command_pool: pool,
            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
        };
        let mut cmd: VkCommandBuffer = null_mut();
        let res = unsafe { (self.fns.alloc_cmds)(self.device, &alloc_ci, &mut cmd) };
        if res != VK_SUCCESS {
            unsafe { (self.fns.destroy_pool)(self.device, pool, null()) };
            return Err(HalError::Backend(format!("vkAllocateCommandBuffers: {res}")));
        }

        let sem = self.create_timeline_sem(0)?;

        let mut recorder = FrameTimeRecorder::new(iterations);
        let mut total_cpu_ms = 0.0f64;
        let mut total_ms = 0.0f64;

        for i in 0..(iterations + 2) {
            let t0 = Instant::now();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    host_payload.as_ptr(),
                    mapped_ptr.cast::<u8>(),
                    payload_bytes as usize,
                );
            }

            if route == TransferRoute::GpuUploadHeap {
                let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
                if i >= 2 {
                    total_cpu_ms += elapsed;
                    total_ms += elapsed;
                    recorder.push_ms(elapsed);
                }
                continue;
            }

            let val = (i + 1) as u64;
            let begin_ci = VkCommandBufferBeginInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                p_next: null(),
                flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                p_inheritance_info: null(),
            };
            let region = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: payload_bytes,
            };
            let tl_submit = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &val,
            };
            let submit = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl_submit).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &sem,
            };

            unsafe {
                (self.fns.reset_cmd)(cmd, 0);
                (self.fns.begin_cmd)(cmd, &begin_ci);
                (self.fns.cmd_copy)(cmd, src.buffer, dst.buffer, 1, &region);
                (self.fns.end_cmd)(cmd);
                let sres = (self.fns.queue_submit)(queue, 1, &submit, 0);
                if sres != VK_SUCCESS {
                    return Err(HalError::Backend(format!("vkQueueSubmit: {sres}")));
                }
            }
            let cpu_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let wait_info = VkSemaphoreWaitInfo {
                s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
                p_next: null(),
                flags: 0,
                semaphore_count: 1,
                p_semaphores: &sem,
                p_values: &val,
            };
            let wres = unsafe { (self.fns.wait_sems)(self.device, &wait_info, 5_000_000_000) };
            if wres != VK_SUCCESS {
                return Err(HalError::DeviceLost { fence_value: val });
            }

            let iter_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if i >= 2 {
                total_cpu_ms += cpu_ms;
                total_ms += iter_ms;
                recorder.push_ms(iter_ms);
            }
        }

        unsafe {
            (self.fns.unmap_mem)(self.device, src.memory);
            (self.fns.destroy_sem)(self.device, sem, null());
            (self.fns.destroy_pool)(self.device, pool, null());
            (self.fns.destroy_buffer)(self.device, src.buffer, null());
            (self.fns.free_mem)(self.device, src.memory, null());
            (self.fns.destroy_buffer)(self.device, dst.buffer, null());
            (self.fns.free_mem)(self.device, dst.memory, null());
        }

        let avg_cpu = total_cpu_ms / (iterations as f64);
        let avg_tot = total_ms / (iterations as f64);
        let gb = (payload_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
        let throughput_gb_s = if avg_tot > 0.0 {
            gb / (avg_tot / 1000.0)
        } else {
            0.0
        };

        Ok(TransferBenchResult {
            backend: BackendKind::Vulkan,
            route,
            payload_bytes,
            iterations,
            avg_cpu_submit_ms: avg_cpu,
            avg_total_ms: avg_tot,
            throughput_gb_s,
            frame_stats: recorder.compute_stats(),
        })
    }

    /// Runs a live GPU A/B transfer benchmark over only the provided coalesced dirty byte ranges.
    /// For `TransferRoute::GpuUploadHeap` (ReBAR), writes directly to mapped VRAM without staging
    /// or `vkQueueSubmit`; for `AsyncCopyQueue` / `ConventionalDirect`, packs only dirty ranges into
    /// host staging and executes a single batched `vkCmdCopyBuffer`. Verifies exact readback bytes.
    pub fn bench_coalesced_transfer(
        &self,
        iterations: usize,
        buffer_bytes: u64,
        dirty_ranges: &[(u64, u64)],
        route: TransferRoute,
    ) -> Result<CoalescedBenchReport, HalError> {
        let iterations = iterations.max(4);
        let ranges: Vec<(u64, u64)> = dirty_ranges
            .iter()
            .copied()
            .filter_map(|(s, e)| {
                let cs = s.min(buffer_bytes);
                let ce = e.min(buffer_bytes);
                (cs < ce).then_some((cs, ce))
            })
            .collect();
        if ranges.is_empty() {
            return Err(HalError::Backend(
                "dirty_ranges must contain at least one non-empty range".to_string(),
            ));
        }

        let dirty_bytes: u64 = ranges.iter().map(|(s, e)| e - s).sum();
        let host_payload: Vec<u8> = (0..buffer_bytes as usize)
            .map(|i| ((i.wrapping_mul(31)) ^ 0xA5) as u8)
            .collect();

        let (dst, mut staging_opt) = if route == TransferRoute::GpuUploadHeap {
            if !self.caps.gpu_upload_rebar {
                return Err(HalError::Backend(
                    "GPU upload ReBAR heap not supported on this adapter".to_string(),
                ));
            }
            (self.alloc_raw_buffer(buffer_bytes, MemoryTier::UploadReBar)?, None)
        } else {
            let dst = self.alloc_raw_buffer(buffer_bytes, MemoryTier::LocalVram)?;
            let src = self.alloc_raw_buffer(dirty_bytes.max(256), MemoryTier::HostStaging)?;
            (dst, Some(src))
        };

        let mut mapped_ptr: *mut c_void = null_mut();
        let map_mem = staging_opt.as_ref().map_or(dst.memory, |s| s.memory);
        let map_size = staging_opt.as_ref().map_or(buffer_bytes, |_| dirty_bytes.max(256));
        let res = unsafe { (self.fns.map_mem)(self.device, map_mem, 0, map_size, 0, &mut mapped_ptr) };
        if res != VK_SUCCESS {
            unsafe {
                if let Some(src) = staging_opt.take() {
                    (self.fns.destroy_buffer)(self.device, src.buffer, null());
                    (self.fns.free_mem)(self.device, src.memory, null());
                }
                (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                (self.fns.free_mem)(self.device, dst.memory, null());
            }
            return Err(HalError::Backend(format!("vkMapMemory(coalesced): {res}")));
        }

        let (queue, q_family) = match route {
            TransferRoute::ConventionalDirect => (self.gfx_queue, self.gfx_family),
            TransferRoute::AsyncCopyQueue | TransferRoute::GpuUploadHeap => {
                (self.dma_queue, self.dma_family)
            }
        };

        let mut pool: VkCommandPool = 0;
        let res = unsafe {
            (self.fns.create_pool)(
                self.device,
                &VkCommandPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                    queue_family_index: q_family,
                },
                null(),
                &mut pool,
            )
        };
        if res != VK_SUCCESS {
            unsafe {
                (self.fns.unmap_mem)(self.device, map_mem);
                if let Some(src) = staging_opt.take() {
                    (self.fns.destroy_buffer)(self.device, src.buffer, null());
                    (self.fns.free_mem)(self.device, src.memory, null());
                }
                (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                (self.fns.free_mem)(self.device, dst.memory, null());
            }
            return Err(HalError::Backend(format!("vkCreateCommandPool(coalesced): {res}")));
        }

        let mut cmd: VkCommandBuffer = null_mut();
        let res = unsafe {
            (self.fns.alloc_cmds)(
                self.device,
                &VkCommandBufferAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                    p_next: null(),
                    command_pool: pool,
                    level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                    command_buffer_count: 1,
                },
                &mut cmd,
            )
        };
        if res != VK_SUCCESS {
            unsafe {
                (self.fns.destroy_pool)(self.device, pool, null());
                (self.fns.unmap_mem)(self.device, map_mem);
                if let Some(src) = staging_opt.take() {
                    (self.fns.destroy_buffer)(self.device, src.buffer, null());
                    (self.fns.free_mem)(self.device, src.memory, null());
                }
                (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                (self.fns.free_mem)(self.device, dst.memory, null());
            }
            return Err(HalError::Backend(format!(
                "vkAllocateCommandBuffers(coalesced): {res}"
            )));
        }

        let sem = match self.create_timeline_semaphore(0) {
            Ok(s) => s,
            Err(e) => {
                unsafe {
                    (self.fns.destroy_pool)(self.device, pool, null());
                    (self.fns.unmap_mem)(self.device, map_mem);
                    if let Some(src) = staging_opt.take() {
                        (self.fns.destroy_buffer)(self.device, src.buffer, null());
                        (self.fns.free_mem)(self.device, src.memory, null());
                    }
                    (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                    (self.fns.free_mem)(self.device, dst.memory, null());
                }
                return Err(e);
            }
        };

        let mut regions = Vec::with_capacity(ranges.len());
        let mut pack_off = 0u64;
        for &(s, e) in &ranges {
            let len = e - s;
            regions.push(VkBufferCopy {
                src_offset: pack_off,
                dst_offset: s,
                size: len,
            });
            pack_off += len;
        }

        let mut recorder = FrameTimeRecorder::new(iterations);
        let mut total_cpu_ms = 0.0f64;
        let mut total_ms = 0.0f64;
        let mut next_sig = 0u64;

        for i in 0..(iterations + 2) {
            let t0 = Instant::now();
            if route == TransferRoute::GpuUploadHeap {
                let dst_base = mapped_ptr.cast::<u8>();
                for &(s, e) in &ranges {
                    let len = (e - s) as usize;
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            host_payload.as_ptr().add(s as usize),
                            dst_base.add(s as usize),
                            len,
                        );
                    }
                }
                let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
                if i >= 2 {
                    total_cpu_ms += elapsed;
                    total_ms += elapsed;
                    recorder.push_ms(elapsed);
                }
                continue;
            }

            let src_base = mapped_ptr.cast::<u8>();
            let mut cursor = 0usize;
            for &(s, e) in &ranges {
                let len = (e - s) as usize;
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        host_payload.as_ptr().add(s as usize),
                        src_base.add(cursor),
                        len,
                    );
                }
                cursor += len;
            }

            next_sig += 1;
            let sig_val = next_sig;
            let begin_ci = VkCommandBufferBeginInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                p_next: null(),
                flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                p_inheritance_info: null(),
            };
            let tl_submit = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &sig_val,
            };
            let submit = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl_submit).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &sem,
            };
            let src_buf = staging_opt.as_ref().unwrap().buffer;
            unsafe {
                (self.fns.reset_cmd)(cmd, 0);
                (self.fns.begin_cmd)(cmd, &begin_ci);
                (self.fns.cmd_copy)(cmd, src_buf, dst.buffer, regions.len() as u32, regions.as_ptr());
                (self.fns.end_cmd)(cmd);
                let sres = (self.fns.queue_submit)(queue, 1, &submit, 0);
                if sres != VK_SUCCESS {
                    (self.fns.destroy_sem)(self.device, sem, null());
                    (self.fns.destroy_pool)(self.device, pool, null());
                    (self.fns.unmap_mem)(self.device, map_mem);
                    if let Some(src) = staging_opt.take() {
                        (self.fns.destroy_buffer)(self.device, src.buffer, null());
                        (self.fns.free_mem)(self.device, src.memory, null());
                    }
                    (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                    (self.fns.free_mem)(self.device, dst.memory, null());
                    return Err(HalError::Backend(format!("vkQueueSubmit(coalesced): {sres}")));
                }
            }
            let cpu_ms = t0.elapsed().as_secs_f64() * 1000.0;
            self.wait_timeline_semaphore(sem, sig_val, 5_000_000_000)?;
            let iter_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if i >= 2 {
                total_cpu_ms += cpu_ms;
                total_ms += iter_ms;
                recorder.push_ms(iter_ms);
            }
        }

        // Verify exact GPU memory contents outside timed loop via readback.
        let mut verified_exact = false;
        unsafe { (self.fns.unmap_mem)(self.device, map_mem) };
        if let Ok(rb) = self.alloc_raw_buffer(buffer_bytes, MemoryTier::HostReadback) {
            next_sig += 1;
            let sig_rb = next_sig;
            let full_copy = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: buffer_bytes,
            };
            let begin_ci = VkCommandBufferBeginInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                p_next: null(),
                flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                p_inheritance_info: null(),
            };
            let tl_rb = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &sig_rb,
            };
            let si_rb = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl_rb).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &sem,
            };
            unsafe {
                (self.fns.reset_cmd)(cmd, 0);
                (self.fns.begin_cmd)(cmd, &begin_ci);
                (self.fns.cmd_copy)(cmd, dst.buffer, rb.buffer, 1, &full_copy);
                (self.fns.end_cmd)(cmd);
                if (self.fns.queue_submit)(queue, 1, &si_rb, 0) == VK_SUCCESS
                    && self.wait_timeline_semaphore(sem, sig_rb, 5_000_000_000).is_ok()
                {
                    let mut rb_ptr: *mut c_void = null_mut();
                    if (self.fns.map_mem)(self.device, rb.memory, 0, buffer_bytes, 0, &mut rb_ptr)
                        == VK_SUCCESS
                    {
                        let slice = std::slice::from_raw_parts(
                            rb_ptr.cast::<u8>(),
                            buffer_bytes as usize,
                        );
                        verified_exact = ranges
                            .iter()
                            .all(|&(s, e)| slice[s as usize..e as usize] == host_payload[s as usize..e as usize]);
                        (self.fns.unmap_mem)(self.device, rb.memory);
                    }
                }
                (self.fns.destroy_buffer)(self.device, rb.buffer, null());
                (self.fns.free_mem)(self.device, rb.memory, null());
            }
        }

        unsafe {
            (self.fns.destroy_sem)(self.device, sem, null());
            (self.fns.destroy_pool)(self.device, pool, null());
            if let Some(src) = staging_opt.take() {
                (self.fns.destroy_buffer)(self.device, src.buffer, null());
                (self.fns.free_mem)(self.device, src.memory, null());
            }
            (self.fns.destroy_buffer)(self.device, dst.buffer, null());
            (self.fns.free_mem)(self.device, dst.memory, null());
        }

        let stats = recorder.compute_stats();
        let saved_pct = if buffer_bytes > 0 {
            100.0 * (1.0 - (dirty_bytes as f64 / buffer_bytes as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };

        Ok(CoalescedBenchReport {
            backend: BackendKind::Vulkan,
            route,
            full_buffer_bytes: buffer_bytes,
            dirty_bytes_uploaded: dirty_bytes,
            region_count: ranges.len(),
            avg_cpu_submit_ms: total_cpu_ms / (iterations as f64),
            avg_total_ms: total_ms / (iterations as f64),
            p95_ms: stats.p95_ms,
            p99_ms: stats.p99_ms,
            pcie_bytes_saved_pct: saved_pct,
            verified_exact,
        })
    }

    /// Benchmarks CPU/GPU Decoupling using an N-in-flight staging & command ring (`dma_queue` +
    /// timeline semaphore). `in_flight_slots = 1` (or `XUMA_SYNC_UPLOAD=1`) models legacy
    /// wait-per-submit behavior; `in_flight_slots = 3` overlaps CPU prep with GPU DMA execution.
    pub fn bench_decoupled_multiframe_ring(
        &self,
        frames: usize,
        in_flight_slots: usize,
        payload_bytes: u64,
    ) -> Result<DecoupledRingBenchReport, HalError> {
        let frames = frames.max(8);
        let rollback_sync = std::env::var_os("XUMA_SYNC_UPLOAD").is_some_and(|v| v == "1");
        let slots = if rollback_sync {
            1
        } else {
            in_flight_slots.clamp(1, 4)
        };
        let payload_bytes = payload_bytes.max(4096);

        struct Slot {
            staging: VkBufferAlloc,
            ptr: *mut u8,
            pool: VkCommandPool,
            cmd: VkCommandBuffer,
            fence: u64,
        }

        let dst = self.alloc_raw_buffer(payload_bytes, MemoryTier::LocalVram)?;
        let sem = match self.create_timeline_semaphore(0) {
            Ok(s) => s,
            Err(e) => {
                unsafe {
                    (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                    (self.fns.free_mem)(self.device, dst.memory, null());
                }
                return Err(e);
            }
        };

        let mut ring: Vec<Slot> = Vec::with_capacity(slots);
        for _ in 0..slots {
            let staging = self.alloc_raw_buffer(payload_bytes, MemoryTier::HostStaging)?;
            let mut ptr: *mut c_void = null_mut();
            let mres =
                unsafe { (self.fns.map_mem)(self.device, staging.memory, 0, payload_bytes, 0, &mut ptr) };
            let mut pool: VkCommandPool = 0;
            let pres = unsafe {
                (self.fns.create_pool)(
                    self.device,
                    &VkCommandPoolCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                        p_next: null(),
                        flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                        queue_family_index: self.dma_family,
                    },
                    null(),
                    &mut pool,
                )
            };
            let mut cmd: VkCommandBuffer = null_mut();
            let cres = if pres == VK_SUCCESS {
                unsafe {
                    (self.fns.alloc_cmds)(
                        self.device,
                        &VkCommandBufferAllocateInfo {
                            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                            p_next: null(),
                            command_pool: pool,
                            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                            command_buffer_count: 1,
                        },
                        &mut cmd,
                    )
                }
            } else {
                pres
            };
            if mres != VK_SUCCESS || pres != VK_SUCCESS || cres != VK_SUCCESS {
                unsafe {
                    if pool != 0 {
                        (self.fns.destroy_pool)(self.device, pool, null());
                    }
                    if !ptr.is_null() {
                        (self.fns.unmap_mem)(self.device, staging.memory);
                    }
                    (self.fns.destroy_buffer)(self.device, staging.buffer, null());
                    (self.fns.free_mem)(self.device, staging.memory, null());
                    for s in ring.drain(..) {
                        (self.fns.destroy_pool)(self.device, s.pool, null());
                        (self.fns.unmap_mem)(self.device, s.staging.memory);
                        (self.fns.destroy_buffer)(self.device, s.staging.buffer, null());
                        (self.fns.free_mem)(self.device, s.staging.memory, null());
                    }
                    (self.fns.destroy_sem)(self.device, sem, null());
                    (self.fns.destroy_buffer)(self.device, dst.buffer, null());
                    (self.fns.free_mem)(self.device, dst.memory, null());
                }
                return Err(HalError::Backend("failed to init Vk decoupled ring slot".to_string()));
            }
            ring.push(Slot {
                staging,
                ptr: ptr.cast(),
                pool,
                cmd,
                fence: 0,
            });
        }

        let mut host_payload = vec![0x5Au8; payload_bytes as usize];
        let mut recorder = FrameTimeRecorder::new(frames);
        let mut total_submit_ms = 0.0f64;
        let mut total_wait_ms = 0.0f64;
        let mut total_frame_ms = 0.0f64;
        let warmup = slots.max(2);
        let total_iters = frames + warmup;
        let mut last_pattern = 0u8;

        for i in 0..total_iters {
            let slot_idx = i % slots;
            let frame_t0 = Instant::now();
            let mut wait_ms = 0.0f64;

            if ring[slot_idx].fence > 0 {
                let target = ring[slot_idx].fence;
                let mut completed = 0u64;
                unsafe { (self.fns.get_sem_val)(self.device, sem, &mut completed) };
                if completed < target {
                    let wt = Instant::now();
                    self.wait_timeline_semaphore(sem, target, 5_000_000_000)?;
                    wait_ms = wt.elapsed().as_secs_f64() * 1000.0;
                }
            }

            let pat = ((i * 17 + 3) & 0xFF) as u8;
            host_payload.fill(pat);
            last_pattern = pat;

            let sub_t0 = Instant::now();
            let sig_val = (i + 1) as u64;
            let begin_ci = VkCommandBufferBeginInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                p_next: null(),
                flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                p_inheritance_info: null(),
            };
            let region = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: payload_bytes,
            };
            let tl_submit = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &sig_val,
            };
            let submit = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl_submit).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &ring[slot_idx].cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &sem,
            };
            unsafe {
                std::ptr::copy_nonoverlapping(
                    host_payload.as_ptr(),
                    ring[slot_idx].ptr,
                    payload_bytes as usize,
                );
                (self.fns.reset_cmd)(ring[slot_idx].cmd, 0);
                (self.fns.begin_cmd)(ring[slot_idx].cmd, &begin_ci);
                (self.fns.cmd_copy)(
                    ring[slot_idx].cmd,
                    ring[slot_idx].staging.buffer,
                    dst.buffer,
                    1,
                    &region,
                );
                (self.fns.end_cmd)(ring[slot_idx].cmd);
                let sres = (self.fns.queue_submit)(self.dma_queue, 1, &submit, 0);
                if sres != VK_SUCCESS {
                    return Err(HalError::Backend(format!("vkQueueSubmit(ring): {sres}")));
                }
            }
            ring[slot_idx].fence = sig_val;
            let submit_ms = sub_t0.elapsed().as_secs_f64() * 1000.0;

            if slots == 1 {
                let wt = Instant::now();
                self.wait_timeline_semaphore(sem, sig_val, 5_000_000_000)?;
                wait_ms += wt.elapsed().as_secs_f64() * 1000.0;
            }

            let frame_ms = frame_t0.elapsed().as_secs_f64() * 1000.0;
            if i >= warmup {
                total_submit_ms += submit_ms;
                total_wait_ms += wait_ms;
                total_frame_ms += frame_ms;
                recorder.push_ms(frame_ms);
            }
        }

        // Wait final frame before verifying readback.
        self.wait_timeline_semaphore(sem, total_iters as u64, 5_000_000_000)?;

        let mut verified_exact = false;
        if let Ok(rb) = self.alloc_raw_buffer(payload_bytes, MemoryTier::HostReadback) {
            let sig_rb = (total_iters + 1) as u64;
            let full_copy = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: payload_bytes,
            };
            let begin_ci = VkCommandBufferBeginInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                p_next: null(),
                flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                p_inheritance_info: null(),
            };
            let tl_rb = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &sig_rb,
            };
            let si_rb = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl_rb).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &ring[0].cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &sem,
            };
            unsafe {
                (self.fns.reset_cmd)(ring[0].cmd, 0);
                (self.fns.begin_cmd)(ring[0].cmd, &begin_ci);
                (self.fns.cmd_copy)(ring[0].cmd, dst.buffer, rb.buffer, 1, &full_copy);
                (self.fns.end_cmd)(ring[0].cmd);
                if (self.fns.queue_submit)(self.dma_queue, 1, &si_rb, 0) == VK_SUCCESS
                    && self.wait_timeline_semaphore(sem, sig_rb, 5_000_000_000).is_ok()
                {
                    let mut rb_ptr: *mut c_void = null_mut();
                    if (self.fns.map_mem)(self.device, rb.memory, 0, payload_bytes, 0, &mut rb_ptr)
                        == VK_SUCCESS
                    {
                        let slice = std::slice::from_raw_parts(
                            rb_ptr.cast::<u8>(),
                            payload_bytes as usize,
                        );
                        verified_exact = slice.iter().all(|&b| b == last_pattern);
                        (self.fns.unmap_mem)(self.device, rb.memory);
                    }
                }
                (self.fns.destroy_buffer)(self.device, rb.buffer, null());
                (self.fns.free_mem)(self.device, rb.memory, null());
            }
        }

        unsafe {
            for s in ring {
                (self.fns.destroy_pool)(self.device, s.pool, null());
                (self.fns.unmap_mem)(self.device, s.staging.memory);
                (self.fns.destroy_buffer)(self.device, s.staging.buffer, null());
                (self.fns.free_mem)(self.device, s.staging.memory, null());
            }
            (self.fns.destroy_sem)(self.device, sem, null());
            (self.fns.destroy_buffer)(self.device, dst.buffer, null());
            (self.fns.free_mem)(self.device, dst.memory, null());
        }

        let stats = recorder.compute_stats();
        let avg_frame_ms = total_frame_ms / (frames as f64);
        let gb = (payload_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
        let throughput_gb_s = if avg_frame_ms > 0.0 {
            gb / (avg_frame_ms / 1000.0)
        } else {
            0.0
        };

        Ok(DecoupledRingBenchReport {
            backend: BackendKind::Vulkan,
            in_flight_slots: slots,
            frames,
            payload_bytes,
            avg_cpu_submit_ms: total_submit_ms / (frames as f64),
            avg_cpu_wait_ms: total_wait_ms / (frames as f64),
            avg_frame_ms,
            p95_ms: stats.p95_ms,
            p99_ms: stats.p99_ms,
            one_pct_low_fps: stats.one_percent_low_fps,
            throughput_gb_s,
            dedicated_copy_queue: self.dedicated_dma_queue(),
            verified_exact,
        })
    }

    /// Submits a non-blocking DMA copy into `dst` using a persistent N=3 staging ring on `dma_queue`
    /// and returns an [`UploadTicket`]. Honors `XUMA_SYNC_UPLOAD=1` to force inline wait.
    pub fn submit_upload_async(&self, dst: BufferId, data: &[u8]) -> Result<UploadTicket, HalError> {
        let dst_buf = {
            let map = self.buffers.lock().unwrap();
            map.get(&dst.0)
                .ok_or(HalError::InvalidHandle(dst.0))?
                .buffer
        };
        let len = data.len() as u64;
        if len == 0 {
            return Ok(UploadTicket(0));
        }
        let mut guard = self.async_ring.lock().unwrap();
        if guard.is_none() {
            let cap = len.max(4 << 20);
            let sem = self.create_timeline_semaphore(0)?;
            let mut slots = Vec::with_capacity(3);
            for _ in 0..3 {
                let staging = self.alloc_raw_buffer(cap, MemoryTier::HostStaging)?;
                let mut sp: *mut c_void = null_mut();
                let mut pool: VkCommandPool = 0;
                let mut cmd: VkCommandBuffer = null_mut();
                unsafe {
                    (self.fns.map_mem)(self.device, staging.memory, 0, cap, 0, &mut sp);
                    (self.fns.create_pool)(
                        self.device,
                        &VkCommandPoolCreateInfo {
                            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                            p_next: null(),
                            flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                            queue_family_index: self.dma_family,
                        },
                        null(),
                        &mut pool,
                    );
                    (self.fns.alloc_cmds)(
                        self.device,
                        &VkCommandBufferAllocateInfo {
                            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                            p_next: null(),
                            command_pool: pool,
                            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                            command_buffer_count: 1,
                        },
                        &mut cmd,
                    );
                }
                slots.push(VkAsyncSlot {
                    staging,
                    staging_ptr: sp.cast(),
                    cap,
                    pool,
                    cmd,
                    fence: 0,
                });
            }
            *guard = Some(VkAsyncUploadRing {
                slots,
                next_slot: 0,
                sem,
                next_val: 0,
            });
        }

        let ring = guard.as_mut().unwrap();
        let idx = ring.next_slot % ring.slots.len();
        ring.next_slot = (idx + 1) % ring.slots.len();

        let prev_fence = ring.slots[idx].fence;
        if prev_fence > 0 {
            let mut completed = 0u64;
            unsafe { (self.fns.get_sem_val)(self.device, ring.sem, &mut completed) };
            if completed < prev_fence {
                self.wait_timeline_semaphore(ring.sem, prev_fence, 5_000_000_000)?;
            }
        }

        if ring.slots[idx].cap < len {
            let old = &mut ring.slots[idx];
            unsafe {
                (self.fns.unmap_mem)(self.device, old.staging.memory);
                (self.fns.destroy_buffer)(self.device, old.staging.buffer, null());
                (self.fns.free_mem)(self.device, old.staging.memory, null());
            }
            let staging = self.alloc_raw_buffer(len, MemoryTier::HostStaging)?;
            let mut sp: *mut c_void = null_mut();
            unsafe { (self.fns.map_mem)(self.device, staging.memory, 0, len, 0, &mut sp) };
            old.staging = staging;
            old.staging_ptr = sp.cast();
            old.cap = len;
        }

        ring.next_val += 1;
        let sig_val = ring.next_val;
        let slot = &mut ring.slots[idx];
        let region = VkBufferCopy {
            src_offset: 0,
            dst_offset: 0,
            size: len,
        };
        let begin_ci = VkCommandBufferBeginInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            p_next: null(),
            flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
            p_inheritance_info: null(),
        };
        let tl_submit = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 0,
            p_wait_semaphore_values: null(),
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig_val,
        };
        let si = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: (&raw const tl_submit).cast(),
            wait_semaphore_count: 0,
            p_wait_semaphores: null(),
            p_wait_dst_stage_mask: null(),
            command_buffer_count: 1,
            p_command_buffers: &slot.cmd,
            signal_semaphore_count: 1,
            p_signal_semaphores: &ring.sem,
        };
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), slot.staging_ptr, data.len());
            (self.fns.reset_cmd)(slot.cmd, 0);
            (self.fns.begin_cmd)(slot.cmd, &begin_ci);
            (self.fns.cmd_copy)(slot.cmd, slot.staging.buffer, dst_buf, 1, &region);
            (self.fns.end_cmd)(slot.cmd);
            let sres = (self.fns.queue_submit)(self.dma_queue, 1, &si, 0);
            if sres != VK_SUCCESS {
                return Err(HalError::Backend(format!("vkQueueSubmit(async_ring): {sres}")));
            }
        }
        slot.fence = sig_val;

        if std::env::var_os("XUMA_SYNC_UPLOAD").is_some_and(|v| v == "1") {
            self.wait_timeline_semaphore(ring.sem, sig_val, 5_000_000_000)?;
        }
        Ok(UploadTicket(sig_val))
    }

    pub fn is_upload_complete(&self, ticket: UploadTicket) -> Result<bool, HalError> {
        if ticket.0 == 0 {
            return Ok(true);
        }
        let guard = self.async_ring.lock().unwrap();
        let Some(ring) = guard.as_ref() else {
            return Ok(true);
        };
        let mut completed = 0u64;
        let res = unsafe { (self.fns.get_sem_val)(self.device, ring.sem, &mut completed) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkGetSemaphoreCounterValue: {res}")));
        }
        Ok(completed >= ticket.0)
    }

    pub fn wait_upload(&self, ticket: UploadTicket, timeout_ms: u32) -> Result<bool, HalError> {
        if ticket.0 == 0 {
            return Ok(true);
        }
        let sem = {
            let guard = self.async_ring.lock().unwrap();
            let Some(ring) = guard.as_ref() else {
                return Ok(true);
            };
            ring.sem
        };
        let timeout_ns = (timeout_ms as u64).saturating_mul(1_000_000);
        let wait_info = VkSemaphoreWaitInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
            p_next: null(),
            flags: 0,
            semaphore_count: 1,
            p_semaphores: &sem,
            p_values: &ticket.0,
        };
        let res = unsafe { (self.fns.wait_sems)(self.device, &wait_info, timeout_ns) };
        Ok(res == VK_SUCCESS)
    }
}

impl GfxDevice for VulkanDevice {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Vulkan
    }

    fn capabilities(&self) -> GfxCapabilities {
        self.caps.clone()
    }

    fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError> {
        if let Some(get_mem2) = self.fns.get_mem_props2 {
            let mut budget = VkPhysicalDeviceMemoryBudgetPropertiesEXT {
                s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT,
                p_next: null_mut(),
                heap_budget: [0; 16],
                heap_usage: [0; 16],
            };
            let mut props2 = VkPhysicalDeviceMemoryProperties2 {
                s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2,
                p_next: (&raw mut budget).cast(),
                memory_properties: unsafe { std::mem::zeroed() },
            };
            unsafe { get_mem2(self.phys, &mut props2) };

            let mut local_budget = 0u64;
            let mut local_usage = 0u64;
            let mut shared_budget = 0u64;
            let mut shared_usage = 0u64;

            for i in 0..props2.memory_properties.memory_heap_count.min(16) as usize {
                let fl = props2.memory_properties.memory_heaps[i].flags;
                if (fl & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) != 0 {
                    local_budget = local_budget.max(budget.heap_budget[i]);
                    local_usage = local_usage.max(budget.heap_usage[i]);
                } else {
                    shared_budget = shared_budget.max(budget.heap_budget[i]);
                    shared_usage = shared_usage.max(budget.heap_usage[i]);
                }
            }
            return Ok(MemoryBudgetInfo {
                local_budget_bytes: local_budget,
                local_usage_bytes: local_usage,
                shared_budget_bytes: shared_budget,
                shared_usage_bytes: shared_usage,
            });
        }

        Ok(MemoryBudgetInfo {
            local_budget_bytes: self.caps.dedicated_vram_bytes,
            local_usage_bytes: 0,
            shared_budget_bytes: 0,
            shared_usage_bytes: 0,
        })
    }

    fn create_buffer(
        &self,
        size_bytes: u64,
        tier: MemoryTier,
        _kind: ResourceKind,
    ) -> Result<BufferId, HalError> {
        let alloc = self.alloc_raw_buffer(size_bytes, tier)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.buffers.lock().unwrap().insert(id, alloc);
        Ok(BufferId(id))
    }

    fn destroy_buffer(&self, id: BufferId) -> Result<(), HalError> {
        let alloc = self
            .buffers
            .lock()
            .unwrap()
            .remove(&id.0)
            .ok_or(HalError::InvalidHandle(id.0))?;
        unsafe {
            (self.fns.destroy_buffer)(self.device, alloc.buffer, null());
            (self.fns.free_mem)(self.device, alloc.memory, null());
        }
        Ok(())
    }

    fn upload_to_buffer(&self, dst: BufferId, data: &[u8]) -> Result<f64, HalError> {
        let dst_buf = {
            let map = self.buffers.lock().unwrap();
            map.get(&dst.0)
                .ok_or(HalError::InvalidHandle(dst.0))?
                .buffer
        };
        let len = data.len() as u64;
        if len == 0 {
            return Ok(0.0);
        }
        let mut guard = self.xfer.lock().unwrap();
        let need_new = guard.as_ref().is_none_or(|r| r.cap < len);
        if need_new {
            if let Some(old) = guard.take() {
                unsafe {
                    (self.fns.destroy_pool)(self.device, old.pool, null());
                    (self.fns.destroy_sem)(self.device, old.sem, null());
                    (self.fns.unmap_mem)(self.device, old.staging.memory);
                    (self.fns.destroy_buffer)(self.device, old.staging.buffer, null());
                    (self.fns.free_mem)(self.device, old.staging.memory, null());
                    (self.fns.unmap_mem)(self.device, old.readback.memory);
                    (self.fns.destroy_buffer)(self.device, old.readback.buffer, null());
                    (self.fns.free_mem)(self.device, old.readback.memory, null());
                }
            }
            let cap = len.max(64 << 20);
            let staging = self.alloc_raw_buffer(cap, MemoryTier::HostStaging)?;
            let readback = self.alloc_raw_buffer(cap, MemoryTier::HostReadback)?;
            let mut sp: *mut c_void = null_mut();
            let mut rp: *mut c_void = null_mut();
            let sem = self.create_timeline_sem(0)?;
            let mut pool: VkCommandPool = 0;
            let mut cmd: VkCommandBuffer = null_mut();
            unsafe {
                (self.fns.map_mem)(self.device, staging.memory, 0, cap, 0, &mut sp);
                (self.fns.map_mem)(self.device, readback.memory, 0, cap, 0, &mut rp);
                (self.fns.create_pool)(
                    self.device,
                    &VkCommandPoolCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                        p_next: null(),
                        flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                        queue_family_index: self.dma_family,
                    },
                    null(),
                    &mut pool,
                );
                (self.fns.alloc_cmds)(
                    self.device,
                    &VkCommandBufferAllocateInfo {
                        s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                        p_next: null(),
                        command_pool: pool,
                        level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                        command_buffer_count: 1,
                    },
                    &mut cmd,
                );
            }
            *guard = Some(VkTransferRing {
                staging,
                staging_ptr: sp.cast(),
                readback,
                readback_ptr: rp.cast(),
                cap,
                pool,
                cmd,
                sem,
                sem_val: 0,
            });
        }
        let ring = guard.as_mut().unwrap();
        ring.sem_val += 1;
        let sig_val = ring.sem_val;

        let t0 = Instant::now();
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ring.staging_ptr, data.len());
            (self.fns.reset_cmd)(ring.cmd, 0);
            (self.fns.begin_cmd)(
                ring.cmd,
                &VkCommandBufferBeginInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                    p_inheritance_info: null(),
                },
            );
            let region = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: len,
            };
            (self.fns.cmd_copy)(ring.cmd, ring.staging.buffer, dst_buf, 1, &region);
            (self.fns.end_cmd)(ring.cmd);

            let tl = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &sig_val,
            };
            let si = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &ring.cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &ring.sem,
            };
            (self.fns.queue_submit)(self.dma_queue, 1, &si, 0);
            (self.fns.wait_sems)(
                self.device,
                &VkSemaphoreWaitInfo {
                    s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
                    p_next: null(),
                    flags: 0,
                    semaphore_count: 1,
                    p_semaphores: &ring.sem,
                    p_values: &sig_val,
                },
                10_000_000_000,
            );
        }
        Ok(t0.elapsed().as_secs_f64() * 1000.0)
    }

    fn readback_from_buffer(&self, src: BufferId, out: &mut [u8]) -> Result<f64, HalError> {
        let src_buf = {
            let map = self.buffers.lock().unwrap();
            map.get(&src.0)
                .ok_or(HalError::InvalidHandle(src.0))?
                .buffer
        };
        let len = out.len() as u64;
        if len == 0 {
            return Ok(0.0);
        }
        let mut guard = self.xfer.lock().unwrap();
        let need_new = guard.as_ref().is_none_or(|r| r.cap < len);
        if need_new {
            if let Some(old) = guard.take() {
                unsafe {
                    (self.fns.destroy_pool)(self.device, old.pool, null());
                    (self.fns.destroy_sem)(self.device, old.sem, null());
                    (self.fns.unmap_mem)(self.device, old.staging.memory);
                    (self.fns.destroy_buffer)(self.device, old.staging.buffer, null());
                    (self.fns.free_mem)(self.device, old.staging.memory, null());
                    (self.fns.unmap_mem)(self.device, old.readback.memory);
                    (self.fns.destroy_buffer)(self.device, old.readback.buffer, null());
                    (self.fns.free_mem)(self.device, old.readback.memory, null());
                }
            }
            let cap = len.max(64 << 20);
            let staging = self.alloc_raw_buffer(cap, MemoryTier::HostStaging)?;
            let readback = self.alloc_raw_buffer(cap, MemoryTier::HostReadback)?;
            let mut sp: *mut c_void = null_mut();
            let mut rp: *mut c_void = null_mut();
            let sem = self.create_timeline_sem(0)?;
            let mut pool: VkCommandPool = 0;
            let mut cmd: VkCommandBuffer = null_mut();
            unsafe {
                (self.fns.map_mem)(self.device, staging.memory, 0, cap, 0, &mut sp);
                (self.fns.map_mem)(self.device, readback.memory, 0, cap, 0, &mut rp);
                (self.fns.create_pool)(
                    self.device,
                    &VkCommandPoolCreateInfo {
                        s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                        p_next: null(),
                        flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                        queue_family_index: self.dma_family,
                    },
                    null(),
                    &mut pool,
                );
                (self.fns.alloc_cmds)(
                    self.device,
                    &VkCommandBufferAllocateInfo {
                        s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                        p_next: null(),
                        command_pool: pool,
                        level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                        command_buffer_count: 1,
                    },
                    &mut cmd,
                );
            }
            *guard = Some(VkTransferRing {
                staging,
                staging_ptr: sp.cast(),
                readback,
                readback_ptr: rp.cast(),
                cap,
                pool,
                cmd,
                sem,
                sem_val: 0,
            });
        }
        let ring = guard.as_mut().unwrap();
        ring.sem_val += 1;
        let sig_val = ring.sem_val;

        let t0 = Instant::now();
        unsafe {
            (self.fns.reset_cmd)(ring.cmd, 0);
            (self.fns.begin_cmd)(
                ring.cmd,
                &VkCommandBufferBeginInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                    p_inheritance_info: null(),
                },
            );
            let region = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: len,
            };
            (self.fns.cmd_copy)(ring.cmd, src_buf, ring.readback.buffer, 1, &region);
            (self.fns.end_cmd)(ring.cmd);

            let tl = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &sig_val,
            };
            let si = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: (&raw const tl).cast(),
                wait_semaphore_count: 0,
                p_wait_semaphores: null(),
                p_wait_dst_stage_mask: null(),
                command_buffer_count: 1,
                p_command_buffers: &ring.cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &ring.sem,
            };
            (self.fns.queue_submit)(self.dma_queue, 1, &si, 0);
            (self.fns.wait_sems)(
                self.device,
                &VkSemaphoreWaitInfo {
                    s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
                    p_next: null(),
                    flags: 0,
                    semaphore_count: 1,
                    p_semaphores: &ring.sem,
                    p_values: &sig_val,
                },
                10_000_000_000,
            );
            std::ptr::copy_nonoverlapping(ring.readback_ptr, out.as_mut_ptr(), out.len());
        }
        Ok(t0.elapsed().as_secs_f64() * 1000.0)
    }

    fn create_fence(&self, initial_value: u64) -> Result<FenceId, HalError> {
        let sem = self.create_timeline_sem(initial_value)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.semaphores.lock().unwrap().insert(id, sem);
        Ok(FenceId(id))
    }

    fn completed_fence_value(&self, fence: FenceId) -> Result<u64, HalError> {
        let map = self.semaphores.lock().unwrap();
        let &sem = map.get(&fence.0).ok_or(HalError::InvalidHandle(fence.0))?;
        let mut val = 0u64;
        let res = unsafe { (self.fns.get_sem_val)(self.device, sem, &mut val) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkGetSemaphoreCounterValue: {res}")));
        }
        Ok(val)
    }

    fn wait_fence_cpu(&self, fence: FenceId, value: u64, timeout_ms: u32) -> Result<bool, HalError> {
        let sem = {
            let map = self.semaphores.lock().unwrap();
            *map.get(&fence.0).ok_or(HalError::InvalidHandle(fence.0))?
        };
        let wait_info = VkSemaphoreWaitInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
            p_next: null(),
            flags: 0,
            semaphore_count: 1,
            p_semaphores: &sem,
            p_values: &value,
        };
        let timeout_ns = (timeout_ms as u64).saturating_mul(1_000_000);
        let res = unsafe { (self.fns.wait_sems)(self.device, &wait_info, timeout_ns) };
        Ok(res == VK_SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_device_alloc_budget_timeline_and_dma_bench() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize on RTX 4060 Ti");
        let budget = dev.query_memory_budget().unwrap();
        assert!(budget.local_budget_bytes > 0);

        let buf = dev
            .create_buffer(65536, MemoryTier::LocalVram, ResourceKind::StructuredBuffer)
            .unwrap();
        dev.destroy_buffer(buf).unwrap();

        let fence = dev.create_fence(11).unwrap();
        assert_eq!(dev.completed_fence_value(fence).unwrap(), 11);
        assert!(dev.wait_fence_cpu(fence, 11, 100).unwrap());

        let res = dev
            .bench_transfer(4, 1 << 20, TransferRoute::AsyncCopyQueue)
            .unwrap();
        assert!(res.avg_total_ms > 0.0);
        assert!(res.throughput_gb_s > 0.0);
    }

    #[test]
    fn vulkan_sparse_image_partial_mip_binding_and_pipeline_cache() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize");
        let report = dev.verify_sparse_2d_image_mip_tail(2048, 2048, 12).unwrap();
        assert!(report.virtual_size_bytes >= 16 << 20);
        assert!(report.mip_tail_bound_bytes < report.virtual_size_bytes);
        assert!(report.vram_saved_pct > 80.0);

        let cache_bytes = dev.verify_pipeline_cache_roundtrip().unwrap();
        assert!(cache_bytes >= 16);
    }

    #[test]
    fn vulkan_sync2_barrier_builder_layouts() {
        use std::mem::size_of;
        assert_eq!(
            size_of::<sync2::VkPhysicalDeviceSynchronization2Features>(),
            24
        );
        assert_eq!(size_of::<sync2::VkMemoryBarrier2>(), 48);
        assert_eq!(size_of::<sync2::VkBufferMemoryBarrier2>(), 80);
        assert_eq!(size_of::<sync2::VkImageMemoryBarrier2>(), 96);
        assert_eq!(size_of::<sync2::VkDependencyInfo>(), 64);

        let mut b = sync2::Sync2BarrierBuilder::new();
        assert!(b.is_empty());
        b.memory(
            sync2::VK_PIPELINE_STAGE_2_COPY_BIT,
            sync2::VK_ACCESS_2_TRANSFER_WRITE_BIT,
            sync2::VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
            sync2::VK_ACCESS_2_SHADER_STORAGE_READ_BIT,
        )
        .buffer(
            1,
            0,
            4096,
            sync2::VK_PIPELINE_STAGE_2_COPY_BIT,
            sync2::VK_ACCESS_2_TRANSFER_WRITE_BIT,
            sync2::VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT,
            sync2::VK_ACCESS_2_SHADER_READ_BIT,
            sync2::VK_QUEUE_FAMILY_IGNORED,
            sync2::VK_QUEUE_FAMILY_IGNORED,
        )
        .image_transition(
            2,
            0,
            1,
            sync2::VK_IMAGE_LAYOUT_UNDEFINED,
            sync2::VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            sync2::VK_PIPELINE_STAGE_2_NONE,
            sync2::VK_ACCESS_2_NONE,
            sync2::VK_PIPELINE_STAGE_2_COPY_BIT,
            sync2::VK_ACCESS_2_TRANSFER_WRITE_BIT,
        );
        assert!(!b.is_empty());
        assert_eq!(b.barrier_counts(), (1, 1, 1));
    }

    #[test]
    fn vulkan_async_sparse_tile_promotion_with_sync2_real_gpu() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize on RTX 4060 Ti");
        assert!(dev.synchronization2_supported());

        let rep = dev
            .verify_async_sparse_tile_promotion_with_sync2(2048, 2048, 12)
            .unwrap();
        assert!(rep.used_sync2_barrier);
        assert!(rep.used_timeline_wait);
        assert!(rep.mip_tail_bound_bytes > 0);
        assert!(rep.tile_promoted_bytes >= 65536);
        assert!(rep.tile_evicted);
        assert!(rep.vram_saved_pct > 75.0);
        println!(
            "ASYNC_SPARSE_SYNC2: virtual={} mip_tail={} tile={} gran={:?} dedicated_sparse_q={} sync2={} timeline={} evicted={} saved={:.1}%",
            rep.virtual_size_bytes,
            rep.mip_tail_bound_bytes,
            rep.tile_promoted_bytes,
            rep.tile_granularity,
            rep.dedicated_sparse_queue,
            rep.used_sync2_barrier,
            rep.used_timeline_wait,
            rep.tile_evicted,
            rep.vram_saved_pct,
        );
    }

    #[test]
    fn vulkan_phase_f3_rebar_vs_coalesced_staging_ab_real_gpu() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize on RTX 4060 Ti");
        let buf_bytes = 4 * (1 << 20);
        let full_range = [(0u64, buf_bytes)];
        // 16 scattered 4 KiB 64 B-aligned dirty chunks (64 KiB total out of 4 MiB = 98.4% saved)
        let dirty: Vec<(u64, u64)> = (0..16u64)
            .map(|i| {
                let off = i * 256 * 1024;
                (off, off + 4096)
            })
            .collect();

        let full = dev
            .bench_coalesced_transfer(16, buf_bytes, &full_range, TransferRoute::ConventionalDirect)
            .unwrap();
        let copy_q = dev
            .bench_coalesced_transfer(16, buf_bytes, &dirty, TransferRoute::AsyncCopyQueue)
            .unwrap();
        let rebar = dev
            .bench_coalesced_transfer(16, buf_bytes, &dirty, TransferRoute::GpuUploadHeap)
            .unwrap();

        assert!(full.verified_exact);
        assert!(copy_q.verified_exact);
        assert!(rebar.verified_exact);
        assert!(copy_q.pcie_bytes_saved_pct > 90.0);
        assert!(rebar.pcie_bytes_saved_pct > 90.0);
    }

    #[test]
    fn vulkan_decoupled_multiframe_ring_real_gpu() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize on RTX 4060 Ti");
        let sync1 = dev.bench_decoupled_multiframe_ring(24, 1, 2 << 20).unwrap();
        let ring3 = dev.bench_decoupled_multiframe_ring(24, 3, 2 << 20).unwrap();
        assert!(sync1.verified_exact);
        assert!(ring3.verified_exact);
        assert!(ring3.dedicated_copy_queue);
    }

    #[test]
    fn vulkan_phase_f4_3queue_async_detile_and_sparse_promote_real_gpu() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize on RTX 4060 Ti");
        assert!(dev.dedicated_compute_queue());
        let w = 512u32;
        let h = 512u32;
        let expected: Vec<u32> = (0..(w * h) as usize)
            .map(|i| (i as u32).wrapping_mul(0x9E37_79B9) ^ 0x5A5A_A5A5)
            .collect();
        let mut tiled = vec![0u32; (w * h) as usize];
        let tiles_x = (w / 8) as usize;
        for y in 0..h as usize {
            let (ty, ly) = (y >> 3, y & 7);
            for x in 0..w as usize {
                let (tx, lx) = (x >> 3, x & 7);
                let m = (lx & 1)
                    | ((ly & 1) << 1)
                    | ((lx & 2) << 1)
                    | ((ly & 2) << 2)
                    | ((lx & 4) << 2)
                    | ((ly & 4) << 3);
                tiled[(ty * tiles_x + tx) * 64 + m] = expected[y * (w as usize) + x];
            }
        }
        let rep = dev
            .verify_f4_async_3queue_detile_and_sparse_promote(&tiled, &expected, w, h)
            .unwrap();
        assert!(rep.verified_exact);
        assert!(rep.dedicated_dma_queue);
        assert!(rep.dedicated_compute_queue);
        assert!(rep.used_sync2);
        assert!(rep.sparse_vram_saved_pct > 75.0);
    }

    #[test]
    fn vulkan_async_upload_ring_3_in_flight_exact_readback() {
        let dev = VulkanDevice::new().expect("Vulkan 1.3 device should initialize on RTX 4060 Ti");
        let sz = 512 * 1024u64;
        let bufs: Vec<BufferId> = (0..3)
            .map(|_| dev.create_buffer(sz, MemoryTier::LocalVram, ResourceKind::StructuredBuffer).unwrap())
            .collect();
        let payloads: Vec<Vec<u8>> = (0..3u8)
            .map(|k| vec![0x30u8 + k; sz as usize])
            .collect();

        let t0 = dev.submit_upload_async(bufs[0], &payloads[0]).unwrap();
        let t1 = dev.submit_upload_async(bufs[1], &payloads[1]).unwrap();
        let t2 = dev.submit_upload_async(bufs[2], &payloads[2]).unwrap();
        assert!(t0.0 < t1.0 && t1.0 < t2.0);
        assert!(dev.wait_upload(t2, 5000).unwrap());
        assert!(dev.is_upload_complete(t0).unwrap());
        assert!(dev.is_upload_complete(t2).unwrap());

        for i in 0..3 {
            let mut rb = vec![0u8; sz as usize];
            dev.readback_from_buffer(bufs[i], &mut rb).unwrap();
            assert_eq!(rb, payloads[i]);
            dev.destroy_buffer(bufs[i]).unwrap();
        }
    }
}
