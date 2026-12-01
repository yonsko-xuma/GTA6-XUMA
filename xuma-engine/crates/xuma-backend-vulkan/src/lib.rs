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
    MemoryTier, ResourceKind, TransferRoute,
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
struct VkBufferCopy {
    src_offset: VkDeviceSize,
    dst_offset: VkDeviceSize,
    size: VkDeviceSize,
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
    cmd_copy: PfnCmdCopyBuffer,
    pub(crate) queue_submit: PfnQueueSubmit,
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

pub struct VulkanDevice {
    lib: *mut c_void,
    pub(crate) instance: VkInstance,
    pub(crate) phys: VkPhysicalDevice,
    pub(crate) device: VkDevice,
    pub(crate) get_inst_proc: PfnGetInstanceProcAddr,
    pub(crate) get_dev_proc: PfnGetDeviceProcAddr,
    pub(crate) gfx_family: u32,
    pub(crate) gfx_queue: VkQueue,
    dma_family: u32,
    dma_queue: VkQueue,
    mem_props: VkPhysicalDeviceMemoryProperties,
    pub(crate) caps: GfxCapabilities,
    device_name: String,
    pub(crate) fns: VkFns,
    next_id: AtomicU64,
    buffers: Mutex<HashMap<u64, VkBufferAlloc>>,
    semaphores: Mutex<HashMap<u64, VkSemaphore>>,
    xfer: Mutex<Option<VkTransferRing>>,
}

// SAFETY: Vulkan handles are synchronized via internal Mutexes and destroyed in reverse acquisition order on Drop.
unsafe impl Send for VulkanDevice {}
unsafe impl Sync for VulkanDevice {}

impl Drop for VulkanDevice {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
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

        let mut timeline_feat = VkPhysicalDeviceTimelineSemaphoreFeatures {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
            p_next: null_mut(),
            timeline_semaphore: 1,
        };

        // Enable sparseBinding (field 44) & sparseResidencyImage2D (field 46) in VkPhysicalDeviceFeatures (55 VkBool32s).
        let mut enabled_features = [0u32; 55];
        enabled_features[44] = 1; // sparseBinding
        enabled_features[46] = 1; // sparseResidencyImage2D

        let dev_ci = VkDeviceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            p_next: (&raw mut timeline_feat).cast(),
            flags: 0,
            queue_create_info_count: q_cis.len() as u32,
            p_queue_create_infos: q_cis.as_ptr(),
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: 0,
            pp_enabled_extension_names: null(),
            p_enabled_features: enabled_features.as_ptr().cast(),
        };

        let mut device: VkDevice = null_mut();
        let res = unsafe { create_dev(phys, &dev_ci, null(), &mut device) };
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
        unsafe {
            get_queue(device, gfx_family, 0, &mut gfx_queue);
            get_queue(device, dma_family, 0, &mut dma_queue);
        }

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
            async_compute_queue: true,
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
            mem_props,
            caps,
            device_name,
            fns,
            next_id: AtomicU64::new(1),
            buffers: Mutex::new(HashMap::new()),
            semaphores: Mutex::new(HashMap::new()),
            xfer: Mutex::new(None),
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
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
}
