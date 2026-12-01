//! XUMA Vulkan Swapchain & Presentation Renderer (`xuma-backend-vulkan/src/swapchain.rs`).
//!
//! Real GPU presentation via dynamic `vulkan-1.dll`:
//! - `VK_KHR_surface` + `VK_KHR_win32_surface` + `VK_KHR_swapchain`
//! - `VkSurfaceKHR`, `VkSwapchainKHR`, `VkImageView` per swapchain image
//! - Binary acquire/present semaphores + per-frame `VkFence` synchronization
//! - Real `vkCmdClearColorImage` + `vkQueueSubmit` + `vkQueuePresentKHR`
//! - Safe `resize()` and strict reverse-order `Drop` teardown.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use xuma_hal::{
    BackendKind, FramePresentReport, GfxRenderer, GfxSwapchain, HalError, MemoryBudgetInfo,
    SwapchainDesc, WindowHandle,
};

type VkResult = i32;
type VkBool32 = u32;
type VkInstance = *mut c_void;
type VkPhysicalDevice = *mut c_void;
type VkDevice = *mut c_void;
type VkQueue = *mut c_void;
type VkCommandBuffer = *mut c_void;
type VkSurfaceKHR = u64;
type VkSwapchainKHR = u64;
type VkImage = u64;
type VkImageView = u64;
type VkSemaphore = u64;
type VkFence = u64;
type VkCommandPool = u64;
type PfnVoidFunction = unsafe extern "system" fn();

const VK_SUCCESS: VkResult = 0;
const VK_SUBOPTIMAL_KHR: VkResult = 1000001003;
const VK_ERROR_OUT_OF_DATE_KHR: VkResult = -1000001004;

const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
const VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO: u32 = 2;
const VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO: u32 = 3;
const VK_STRUCTURE_TYPE_SUBMIT_INFO: u32 = 4;
const VK_STRUCTURE_TYPE_FENCE_CREATE_INFO: u32 = 8;
const VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO: u32 = 9;
const VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO: u32 = 15;
const VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO: u32 = 39;
const VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO: u32 = 40;
const VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO: u32 = 42;
const VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER: u32 = 45;
const VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR: u32 = 1000001000;
const VK_STRUCTURE_TYPE_PRESENT_INFO_KHR: u32 = 1000001001;
const VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR: u32 = 1000009000;
const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2: u32 = 1000059006;
const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT: u32 = 1000237000;

const VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: u32 = 2;
const VK_QUEUE_GRAPHICS_BIT: u32 = 0x1;
const VK_FENCE_CREATE_SIGNALED_BIT: u32 = 0x1;
const VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT: u32 = 0x2;
const VK_COMMAND_BUFFER_LEVEL_PRIMARY: u32 = 0;
const VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT: u32 = 0x1;

const VK_IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 0x2;
const VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT: u32 = 0x10;
const VK_SHARING_MODE_EXCLUSIVE: u32 = 0;
const VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR: u32 = 0x1;
const VK_PRESENT_MODE_IMMEDIATE_KHR: u32 = 0;
const VK_PRESENT_MODE_FIFO_KHR: u32 = 2;
const VK_IMAGE_VIEW_TYPE_2D: u32 = 1;
const VK_IMAGE_ASPECT_COLOR_BIT: u32 = 0x1;
const VK_IMAGE_LAYOUT_UNDEFINED: u32 = 0;
const VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: u32 = 7;
const VK_IMAGE_LAYOUT_PRESENT_SRC_KHR: u32 = 1000001002;
const VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT: u32 = 0x1;
const VK_PIPELINE_STAGE_TRANSFER_BIT: u32 = 0x1000;
const VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT: u32 = 0x2000;
const VK_ACCESS_TRANSFER_WRITE_BIT: u32 = 0x1000;
const VK_QUEUE_FAMILY_IGNORED: u32 = !0u32;
const VK_MEMORY_HEAP_DEVICE_LOCAL_BIT: u32 = 0x1;

const MAX_FRAMES_IN_FLIGHT: usize = 2;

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
struct VkWin32SurfaceCreateInfoKHR {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    hinstance: *mut c_void,
    hwnd: *mut c_void,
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
struct VkExtent2D {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkExtent3D {
    width: u32,
    height: u32,
    depth: u32,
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
struct VkSurfaceCapabilitiesKHR {
    min_image_count: u32,
    max_image_count: u32,
    current_extent: VkExtent2D,
    min_image_extent: VkExtent2D,
    max_image_extent: VkExtent2D,
    max_image_array_layers: u32,
    supported_transforms: u32,
    current_transform: u32,
    supported_composite_alpha: u32,
    supported_usage_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkSurfaceFormatKHR {
    format: u32,
    color_space: u32,
}

#[repr(C)]
struct VkDeviceQueueCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    queue_family_index: u32,
    queue_count: u32,
    p_queue_priorities: *const f32,
}

#[repr(C)]
struct VkDeviceCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    queue_create_info_count: u32,
    p_queue_create_infos: *const VkDeviceQueueCreateInfo,
    enabled_layer_count: u32,
    pp_enabled_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    pp_enabled_extension_names: *const *const c_char,
    p_enabled_features: *const c_void,
}

#[repr(C)]
struct VkSwapchainCreateInfoKHR {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    surface: VkSurfaceKHR,
    min_image_count: u32,
    image_format: u32,
    image_color_space: u32,
    image_extent: VkExtent2D,
    image_array_layers: u32,
    image_usage: u32,
    image_sharing_mode: u32,
    queue_family_index_count: u32,
    p_queue_family_indices: *const u32,
    pre_transform: u32,
    composite_alpha: u32,
    present_mode: u32,
    clipped: VkBool32,
    old_swapchain: VkSwapchainKHR,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkComponentMapping {
    r: u32,
    g: u32,
    b: u32,
    a: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkImageSubresourceRange {
    aspect_mask: u32,
    base_mip_level: u32,
    level_count: u32,
    base_array_layer: u32,
    layer_count: u32,
}

#[repr(C)]
struct VkImageViewCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    image: VkImage,
    view_type: u32,
    format: u32,
    components: VkComponentMapping,
    subresource_range: VkImageSubresourceRange,
}

#[repr(C)]
struct VkSemaphoreCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
}

#[repr(C)]
struct VkFenceCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
}

#[repr(C)]
struct VkCommandPoolCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    queue_family_index: u32,
}

#[repr(C)]
struct VkCommandBufferAllocateInfo {
    s_type: u32,
    p_next: *const c_void,
    command_pool: VkCommandPool,
    level: u32,
    command_buffer_count: u32,
}

#[repr(C)]
struct VkCommandBufferBeginInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    p_inheritance_info: *const c_void,
}

#[repr(C)]
struct VkImageMemoryBarrier {
    s_type: u32,
    p_next: *const c_void,
    src_access_mask: u32,
    dst_access_mask: u32,
    old_layout: u32,
    new_layout: u32,
    src_queue_family_index: u32,
    dst_queue_family_index: u32,
    image: VkImage,
    subresource_range: VkImageSubresourceRange,
}

#[repr(C)]
struct VkClearColorValue {
    float32: [f32; 4],
}

#[repr(C)]
struct VkSubmitInfo {
    s_type: u32,
    p_next: *const c_void,
    wait_semaphore_count: u32,
    p_wait_semaphores: *const VkSemaphore,
    p_wait_dst_stage_mask: *const u32,
    command_buffer_count: u32,
    p_command_buffers: *const VkCommandBuffer,
    signal_semaphore_count: u32,
    p_signal_semaphores: *const VkSemaphore,
}

#[repr(C)]
struct VkPresentInfoKHR {
    s_type: u32,
    p_next: *const c_void,
    wait_semaphore_count: u32,
    p_wait_semaphores: *const VkSemaphore,
    swapchain_count: u32,
    p_swapchains: *const VkSwapchainKHR,
    p_image_indices: *const u32,
    p_results: *mut VkResult,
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
struct VkPhysicalDeviceMemoryProperties {
    memory_type_count: u32,
    memory_types: [VkMemoryType; 32],
    memory_heap_count: u32,
    memory_heaps: [VkMemoryHeap; 16],
}

#[repr(C)]
struct VkPhysicalDeviceMemoryBudgetPropertiesEXT {
    s_type: u32,
    p_next: *mut c_void,
    heap_budget: [u64; 16],
    heap_usage: [u64; 16],
}

#[repr(C)]
struct VkPhysicalDeviceMemoryProperties2 {
    s_type: u32,
    p_next: *mut c_void,
    memory_properties: VkPhysicalDeviceMemoryProperties,
}

type PfnGetInstanceProcAddr =
    unsafe extern "system" fn(VkInstance, *const c_char) -> Option<PfnVoidFunction>;
type PfnGetDeviceProcAddr =
    unsafe extern "system" fn(VkDevice, *const c_char) -> Option<PfnVoidFunction>;
type PfnCreateInstance =
    unsafe extern "system" fn(*const VkInstanceCreateInfo, *const c_void, *mut VkInstance) -> VkResult;
type PfnDestroyInstance = unsafe extern "system" fn(VkInstance, *const c_void);
type PfnCreateWin32Surface = unsafe extern "system" fn(
    VkInstance,
    *const VkWin32SurfaceCreateInfoKHR,
    *const c_void,
    *mut VkSurfaceKHR,
) -> VkResult;
type PfnDestroySurface = unsafe extern "system" fn(VkInstance, VkSurfaceKHR, *const c_void);
type PfnEnumDevices =
    unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> VkResult;
type PfnGetProps = unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties);
type PfnGetQueues =
    unsafe extern "system" fn(VkPhysicalDevice, *mut u32, *mut VkQueueFamilyProperties);
type PfnGetSurfaceSupport =
    unsafe extern "system" fn(VkPhysicalDevice, u32, VkSurfaceKHR, *mut VkBool32) -> VkResult;
type PfnGetSurfaceCaps =
    unsafe extern "system" fn(VkPhysicalDevice, VkSurfaceKHR, *mut VkSurfaceCapabilitiesKHR) -> VkResult;
type PfnGetSurfaceFormats = unsafe extern "system" fn(
    VkPhysicalDevice,
    VkSurfaceKHR,
    *mut u32,
    *mut VkSurfaceFormatKHR,
) -> VkResult;
type PfnGetMemProps2 =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties2);
type PfnCreateDevice = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const VkDeviceCreateInfo,
    *const c_void,
    *mut VkDevice,
) -> VkResult;
type PfnDestroyDevice = unsafe extern "system" fn(VkDevice, *const c_void);
type PfnDeviceWaitIdle = unsafe extern "system" fn(VkDevice) -> VkResult;
type PfnGetQueue = unsafe extern "system" fn(VkDevice, u32, u32, *mut VkQueue);
type PfnCreateSwapchain = unsafe extern "system" fn(
    VkDevice,
    *const VkSwapchainCreateInfoKHR,
    *const c_void,
    *mut VkSwapchainKHR,
) -> VkResult;
type PfnDestroySwapchain = unsafe extern "system" fn(VkDevice, VkSwapchainKHR, *const c_void);
type PfnGetSwapchainImages =
    unsafe extern "system" fn(VkDevice, VkSwapchainKHR, *mut u32, *mut VkImage) -> VkResult;
type PfnCreateImageView = unsafe extern "system" fn(
    VkDevice,
    *const VkImageViewCreateInfo,
    *const c_void,
    *mut VkImageView,
) -> VkResult;
type PfnDestroyImageView = unsafe extern "system" fn(VkDevice, VkImageView, *const c_void);
type PfnAcquireNextImage = unsafe extern "system" fn(
    VkDevice,
    VkSwapchainKHR,
    u64,
    VkSemaphore,
    VkFence,
    *mut u32,
) -> VkResult;
type PfnQueuePresent = unsafe extern "system" fn(VkQueue, *const VkPresentInfoKHR) -> VkResult;
type PfnCreateSem = unsafe extern "system" fn(
    VkDevice,
    *const VkSemaphoreCreateInfo,
    *const c_void,
    *mut VkSemaphore,
) -> VkResult;
type PfnDestroySem = unsafe extern "system" fn(VkDevice, VkSemaphore, *const c_void);
type PfnCreateFence = unsafe extern "system" fn(
    VkDevice,
    *const VkFenceCreateInfo,
    *const c_void,
    *mut VkFence,
) -> VkResult;
type PfnDestroyFence = unsafe extern "system" fn(VkDevice, VkFence, *const c_void);
type PfnWaitFences = unsafe extern "system" fn(VkDevice, u32, *const VkFence, VkBool32, u64) -> VkResult;
type PfnResetFences = unsafe extern "system" fn(VkDevice, u32, *const VkFence) -> VkResult;
type PfnCreatePool = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandPoolCreateInfo,
    *const c_void,
    *mut VkCommandPool,
) -> VkResult;
type PfnDestroyPool = unsafe extern "system" fn(VkDevice, VkCommandPool, *const c_void);
type PfnAllocCmds = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandBufferAllocateInfo,
    *mut VkCommandBuffer,
) -> VkResult;
type PfnResetCmd = unsafe extern "system" fn(VkCommandBuffer, u32) -> VkResult;
type PfnBeginCmd =
    unsafe extern "system" fn(VkCommandBuffer, *const VkCommandBufferBeginInfo) -> VkResult;
type PfnEndCmd = unsafe extern "system" fn(VkCommandBuffer) -> VkResult;
type PfnCmdBarrier = unsafe extern "system" fn(
    VkCommandBuffer,
    u32,
    u32,
    u32,
    u32,
    *const c_void,
    u32,
    *const c_void,
    u32,
    *const VkImageMemoryBarrier,
);
type PfnCmdClearColor = unsafe extern "system" fn(
    VkCommandBuffer,
    VkImage,
    u32,
    *const VkClearColorValue,
    u32,
    *const VkImageSubresourceRange,
);
type PfnQueueSubmit =
    unsafe extern "system" fn(VkQueue, u32, *const VkSubmitInfo, VkFence) -> VkResult;

unsafe fn load_i<T>(g: PfnGetInstanceProcAddr, i: VkInstance, n: &'static CStr) -> Result<T, HalError> {
    let f = unsafe { g(i, n.as_ptr()) }.ok_or_else(|| HalError::Backend(format!("missing {:?}", n)))?;
    Ok(unsafe { std::mem::transmute_copy(&f) })
}

unsafe fn load_d<T>(g: PfnGetDeviceProcAddr, d: VkDevice, n: &'static CStr) -> Result<T, HalError> {
    let f = unsafe { g(d, n.as_ptr()) }.ok_or_else(|| HalError::Backend(format!("missing {:?}", n)))?;
    Ok(unsafe { std::mem::transmute_copy(&f) })
}

struct SwapFns {
    destroy_instance: PfnDestroyInstance,
    destroy_surface: PfnDestroySurface,
    get_surface_caps: PfnGetSurfaceCaps,
    get_surface_formats: PfnGetSurfaceFormats,
    get_mem_props2: Option<PfnGetMemProps2>,
    destroy_device: PfnDestroyDevice,
    device_wait_idle: PfnDeviceWaitIdle,
    create_swapchain: PfnCreateSwapchain,
    destroy_swapchain: PfnDestroySwapchain,
    get_swapchain_images: PfnGetSwapchainImages,
    create_image_view: PfnCreateImageView,
    destroy_image_view: PfnDestroyImageView,
    acquire_next_image: PfnAcquireNextImage,
    queue_present: PfnQueuePresent,
    destroy_sem: PfnDestroySem,
    destroy_fence: PfnDestroyFence,
    wait_fences: PfnWaitFences,
    reset_fences: PfnResetFences,
    destroy_pool: PfnDestroyPool,
    reset_cmd: PfnResetCmd,
    begin_cmd: PfnBeginCmd,
    end_cmd: PfnEndCmd,
    cmd_barrier: PfnCmdBarrier,
    cmd_clear_color: PfnCmdClearColor,
    queue_submit: PfnQueueSubmit,
}

pub struct VulkanSwapchainRenderer {
    lib: *mut c_void,
    instance: VkInstance,
    surface: VkSurfaceKHR,
    phys: VkPhysicalDevice,
    device: VkDevice,
    queue: VkQueue,
    swapchain: VkSwapchainKHR,
    images: Vec<VkImage>,
    views: Vec<VkImageView>,
    cmd_pool: VkCommandPool,
    cmds: [VkCommandBuffer; MAX_FRAMES_IN_FLIGHT],
    img_avail: [VkSemaphore; MAX_FRAMES_IN_FLIGHT],
    render_done: [VkSemaphore; MAX_FRAMES_IN_FLIGHT],
    in_flight: [VkFence; MAX_FRAMES_IN_FLIGHT],
    fns: SwapFns,
    gpu_name: String,
    width: u32,
    height: u32,
    requested_buffers: u32,
    vsync: bool,
    frame_slot: usize,
    frame_index: u64,
}

impl VulkanSwapchainRenderer {
    pub fn new(window: WindowHandle, desc: SwapchainDesc) -> Result<Self, HalError> {
        let dll: Vec<u16> = "vulkan-1.dll\0".encode_utf16().collect();
        let lib = unsafe { LoadLibraryW(dll.as_ptr()) };
        if lib.is_null() {
            return Err(HalError::BackendUnavailable(BackendKind::Vulkan));
        }

        let raw = unsafe { GetProcAddress(lib, c"vkGetInstanceProcAddr".as_ptr().cast()) }
            .ok_or(HalError::BackendUnavailable(BackendKind::Vulkan))?;
        let gipa: PfnGetInstanceProcAddr = unsafe { std::mem::transmute(raw) };

        let create_inst: PfnCreateInstance = unsafe { load_i(gipa, null_mut(), c"vkCreateInstance") }?;
        let app_info = VkApplicationInfo {
            s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
            p_next: null(),
            p_application_name: c"xuma-first-frame".as_ptr(),
            application_version: 1,
            p_engine_name: c"XUMA ENGINE".as_ptr(),
            engine_version: 1,
            api_version: (1 << 22) | (3 << 12),
        };
        let inst_exts: [*const c_char; 2] = [
            c"VK_KHR_surface".as_ptr(),
            c"VK_KHR_win32_surface".as_ptr(),
        ];
        let inst_ci = VkInstanceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            p_application_info: &app_info,
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: inst_exts.len() as u32,
            pp_enabled_extension_names: inst_exts.as_ptr(),
        };
        let mut instance: VkInstance = null_mut();
        let res = unsafe { create_inst(&inst_ci, null(), &mut instance) };
        if res != VK_SUCCESS || instance.is_null() {
            unsafe { FreeLibrary(lib) };
            return Err(HalError::Backend(format!("vkCreateInstance(surface): {res}")));
        }

        let destroy_instance: PfnDestroyInstance = unsafe { load_i(gipa, instance, c"vkDestroyInstance") }?;
        let create_surface: PfnCreateWin32Surface = unsafe { load_i(gipa, instance, c"vkCreateWin32SurfaceKHR") }?;
        let destroy_surface: PfnDestroySurface = unsafe { load_i(gipa, instance, c"vkDestroySurfaceKHR") }?;
        let enum_devs: PfnEnumDevices = unsafe { load_i(gipa, instance, c"vkEnumeratePhysicalDevices") }?;
        let get_props: PfnGetProps = unsafe { load_i(gipa, instance, c"vkGetPhysicalDeviceProperties") }?;
        let get_queues: PfnGetQueues = unsafe { load_i(gipa, instance, c"vkGetPhysicalDeviceQueueFamilyProperties") }?;
        let get_surf_sup: PfnGetSurfaceSupport = unsafe { load_i(gipa, instance, c"vkGetPhysicalDeviceSurfaceSupportKHR") }?;
        let get_surface_caps: PfnGetSurfaceCaps = unsafe { load_i(gipa, instance, c"vkGetPhysicalDeviceSurfaceCapabilitiesKHR") }?;
        let get_surface_formats: PfnGetSurfaceFormats = unsafe { load_i(gipa, instance, c"vkGetPhysicalDeviceSurfaceFormatsKHR") }?;
        let get_mem_props2: Option<PfnGetMemProps2> = unsafe {
            gipa(instance, c"vkGetPhysicalDeviceMemoryProperties2".as_ptr()).map(|f| std::mem::transmute(f))
        };
        let create_dev: PfnCreateDevice = unsafe { load_i(gipa, instance, c"vkCreateDevice") }?;
        let gdpa: PfnGetDeviceProcAddr = unsafe { load_i(gipa, instance, c"vkGetDeviceProcAddr") }?;

        let surf_ci = VkWin32SurfaceCreateInfoKHR {
            s_type: VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR,
            p_next: null(),
            flags: 0,
            hinstance: window.raw_instance as *mut c_void,
            hwnd: window.raw_window as *mut c_void,
        };
        let mut surface: VkSurfaceKHR = 0;
        let res = unsafe { create_surface(instance, &surf_ci, null(), &mut surface) };
        if res != VK_SUCCESS || surface == 0 {
            unsafe {
                destroy_instance(instance, null());
                FreeLibrary(lib);
            }
            return Err(HalError::Backend(format!("vkCreateWin32SurfaceKHR: {res}")));
        }

        let mut dcount = 0u32;
        unsafe { enum_devs(instance, &mut dcount, null_mut()) };
        let mut devs = vec![null_mut(); dcount as usize];
        unsafe { enum_devs(instance, &mut dcount, devs.as_mut_ptr()) };

        let mut chosen: Option<(VkPhysicalDevice, u32, String, bool)> = None;
        for d in devs {
            let mut props: VkPhysicalDeviceProperties = unsafe { std::mem::zeroed() };
            unsafe { get_props(d, &mut props) };
            let mut qcount = 0u32;
            unsafe { get_queues(d, &mut qcount, null_mut()) };
            let mut qs = vec![
                VkQueueFamilyProperties {
                    queue_flags: 0,
                    queue_count: 0,
                    timestamp_valid_bits: 0,
                    min_image_transfer_granularity: VkExtent3D { width: 0, height: 0, depth: 0 },
                };
                qcount as usize
            ];
            unsafe { get_queues(d, &mut qcount, qs.as_mut_ptr()) };

            for (qi, q) in qs.iter().enumerate() {
                if (q.queue_flags & VK_QUEUE_GRAPHICS_BIT) == 0 {
                    continue;
                }
                let mut sup: VkBool32 = 0;
                unsafe { get_surf_sup(d, qi as u32, surface, &mut sup) };
                if sup != 0 {
                    let is_disc = props.device_type == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
                    let name = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }
                        .to_string_lossy()
                        .into_owned();
                    if chosen.as_ref().is_none_or(|(_, _, _, prev_disc)| is_disc && !prev_disc) {
                        chosen = Some((d, qi as u32, name, is_disc));
                    }
                    break;
                }
            }
        }

        let (phys, q_family, gpu_name, _) =
            chosen.ok_or(HalError::BackendUnavailable(BackendKind::Vulkan))?;

        let prio = 1.0f32;
        let q_ci = VkDeviceQueueCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            queue_family_index: q_family,
            queue_count: 1,
            p_queue_priorities: &prio,
        };
        let dev_exts: [*const c_char; 1] = [c"VK_KHR_swapchain".as_ptr()];
        let dev_ci = VkDeviceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            queue_create_info_count: 1,
            p_queue_create_infos: &q_ci,
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: dev_exts.len() as u32,
            pp_enabled_extension_names: dev_exts.as_ptr(),
            p_enabled_features: null(),
        };
        let mut device: VkDevice = null_mut();
        let res = unsafe { create_dev(phys, &dev_ci, null(), &mut device) };
        if res != VK_SUCCESS || device.is_null() {
            unsafe {
                destroy_surface(instance, surface, null());
                destroy_instance(instance, null());
                FreeLibrary(lib);
            }
            return Err(HalError::Backend(format!("vkCreateDevice(swapchain): {res}")));
        }

        let get_queue: PfnGetQueue = unsafe { load_d(gdpa, device, c"vkGetDeviceQueue") }?;
        let mut queue: VkQueue = null_mut();
        unsafe { get_queue(device, q_family, 0, &mut queue) };

        let create_sem: PfnCreateSem = unsafe { load_d(gdpa, device, c"vkCreateSemaphore") }?;
        let create_fence: PfnCreateFence = unsafe { load_d(gdpa, device, c"vkCreateFence") }?;
        let create_pool: PfnCreatePool = unsafe { load_d(gdpa, device, c"vkCreateCommandPool") }?;
        let alloc_cmds: PfnAllocCmds = unsafe { load_d(gdpa, device, c"vkAllocateCommandBuffers") }?;

        let fns = SwapFns {
            destroy_instance,
            destroy_surface,
            get_surface_caps,
            get_surface_formats,
            get_mem_props2,
            destroy_device: unsafe { load_d(gdpa, device, c"vkDestroyDevice") }?,
            device_wait_idle: unsafe { load_d(gdpa, device, c"vkDeviceWaitIdle") }?,
            create_swapchain: unsafe { load_d(gdpa, device, c"vkCreateSwapchainKHR") }?,
            destroy_swapchain: unsafe { load_d(gdpa, device, c"vkDestroySwapchainKHR") }?,
            get_swapchain_images: unsafe { load_d(gdpa, device, c"vkGetSwapchainImagesKHR") }?,
            create_image_view: unsafe { load_d(gdpa, device, c"vkCreateImageView") }?,
            destroy_image_view: unsafe { load_d(gdpa, device, c"vkDestroyImageView") }?,
            acquire_next_image: unsafe { load_d(gdpa, device, c"vkAcquireNextImageKHR") }?,
            queue_present: unsafe { load_d(gdpa, device, c"vkQueuePresentKHR") }?,
            destroy_sem: unsafe { load_d(gdpa, device, c"vkDestroySemaphore") }?,
            destroy_fence: unsafe { load_d(gdpa, device, c"vkDestroyFence") }?,
            wait_fences: unsafe { load_d(gdpa, device, c"vkWaitForFences") }?,
            reset_fences: unsafe { load_d(gdpa, device, c"vkResetFences") }?,
            destroy_pool: unsafe { load_d(gdpa, device, c"vkDestroyCommandPool") }?,
            reset_cmd: unsafe { load_d(gdpa, device, c"vkResetCommandBuffer") }?,
            begin_cmd: unsafe { load_d(gdpa, device, c"vkBeginCommandBuffer") }?,
            end_cmd: unsafe { load_d(gdpa, device, c"vkEndCommandBuffer") }?,
            cmd_barrier: unsafe { load_d(gdpa, device, c"vkCmdPipelineBarrier") }?,
            cmd_clear_color: unsafe { load_d(gdpa, device, c"vkCmdClearColorImage") }?,
            queue_submit: unsafe { load_d(gdpa, device, c"vkQueueSubmit") }?,
        };

        let mut cmd_pool: VkCommandPool = 0;
        unsafe {
            create_pool(
                device,
                &VkCommandPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                    queue_family_index: q_family,
                },
                null(),
                &mut cmd_pool,
            );
        }
        let mut cmds = [null_mut(); MAX_FRAMES_IN_FLIGHT];
        unsafe {
            alloc_cmds(
                device,
                &VkCommandBufferAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                    p_next: null(),
                    command_pool: cmd_pool,
                    level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                    command_buffer_count: MAX_FRAMES_IN_FLIGHT as u32,
                },
                cmds.as_mut_ptr(),
            );
        }

        let mut img_avail = [0u64; MAX_FRAMES_IN_FLIGHT];
        let mut render_done = [0u64; MAX_FRAMES_IN_FLIGHT];
        let mut in_flight = [0u64; MAX_FRAMES_IN_FLIGHT];
        let sci = VkSemaphoreCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            p_next: null(),
            flags: 0,
        };
        let fci = VkFenceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
            p_next: null(),
            flags: VK_FENCE_CREATE_SIGNALED_BIT,
        };
        for i in 0..MAX_FRAMES_IN_FLIGHT {
            unsafe {
                create_sem(device, &sci, null(), &mut img_avail[i]);
                create_sem(device, &sci, null(), &mut render_done[i]);
                create_fence(device, &fci, null(), &mut in_flight[i]);
            }
        }

        let mut renderer = Self {
            lib,
            instance,
            surface,
            phys,
            device,
            queue,
            swapchain: 0,
            images: Vec::new(),
            views: Vec::new(),
            cmd_pool,
            cmds,
            img_avail,
            render_done,
            in_flight,
            fns,
            gpu_name,
            width: desc.width.max(1),
            height: desc.height.max(1),
            requested_buffers: desc.buffer_count.clamp(2, 3),
            vsync: desc.vsync,
            frame_slot: 0,
            frame_index: 0,
        };
        renderer.recreate_swapchain(desc.width.max(1), desc.height.max(1))?;
        Ok(renderer)
    }

    fn destroy_swapchain_objects(&mut self) {
        for v in self.views.drain(..) {
            unsafe { (self.fns.destroy_image_view)(self.device, v, null()) };
        }
        self.images.clear();
        if self.swapchain != 0 {
            unsafe { (self.fns.destroy_swapchain)(self.device, self.swapchain, null()) };
            self.swapchain = 0;
        }
    }

    fn recreate_swapchain(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
        }
        self.destroy_swapchain_objects();

        let mut caps: VkSurfaceCapabilitiesKHR = unsafe { std::mem::zeroed() };
        let res = unsafe { (self.fns.get_surface_caps)(self.phys, self.surface, &mut caps) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!(
                "vkGetPhysicalDeviceSurfaceCapabilitiesKHR: {res}"
            )));
        }

        let mut fcount = 0u32;
        unsafe { (self.fns.get_surface_formats)(self.phys, self.surface, &mut fcount, null_mut()) };
        let mut formats = vec![VkSurfaceFormatKHR { format: 44, color_space: 0 }; fcount as usize];
        if fcount > 0 {
            unsafe {
                (self.fns.get_surface_formats)(
                    self.phys,
                    self.surface,
                    &mut fcount,
                    formats.as_mut_ptr(),
                );
            }
        }
        let chosen_fmt = formats
            .iter()
            .find(|f| f.format == 44 || f.format == 37) // B8G8R8A8_UNORM or R8G8B8A8_UNORM
            .copied()
            .unwrap_or(formats[0]);

        let extent = if caps.current_extent.width != u32::MAX && caps.current_extent.width > 0 {
            caps.current_extent
        } else {
            VkExtent2D {
                width: width.clamp(caps.min_image_extent.width, caps.max_image_extent.width.max(1)),
                height: height.clamp(caps.min_image_extent.height, caps.max_image_extent.height.max(1)),
            }
        };

        let mut min_images = self.requested_buffers.max(caps.min_image_count);
        if caps.max_image_count > 0 {
            min_images = min_images.min(caps.max_image_count);
        }

        let sc_ci = VkSwapchainCreateInfoKHR {
            s_type: VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
            p_next: null(),
            flags: 0,
            surface: self.surface,
            min_image_count: min_images,
            image_format: chosen_fmt.format,
            image_color_space: chosen_fmt.color_space,
            image_extent: extent,
            image_array_layers: 1,
            image_usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
            image_sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: null(),
            pre_transform: caps.current_transform,
            composite_alpha: VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
            present_mode: if self.vsync {
                VK_PRESENT_MODE_FIFO_KHR
            } else {
                VK_PRESENT_MODE_IMMEDIATE_KHR
            },
            clipped: 1,
            old_swapchain: 0,
        };
        let mut swapchain: VkSwapchainKHR = 0;
        let res = unsafe { (self.fns.create_swapchain)(self.device, &sc_ci, null(), &mut swapchain) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateSwapchainKHR: {res}")));
        }

        let mut icount = 0u32;
        unsafe { (self.fns.get_swapchain_images)(self.device, swapchain, &mut icount, null_mut()) };
        let mut images = vec![0u64; icount as usize];
        unsafe {
            (self.fns.get_swapchain_images)(self.device, swapchain, &mut icount, images.as_mut_ptr());
        }

        let mut views = Vec::with_capacity(images.len());
        for &img in &images {
            let vci = VkImageViewCreateInfo {
                s_type: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                p_next: null(),
                flags: 0,
                image: img,
                view_type: VK_IMAGE_VIEW_TYPE_2D,
                format: chosen_fmt.format,
                components: VkComponentMapping { r: 0, g: 0, b: 0, a: 0 },
                subresource_range: VkImageSubresourceRange {
                    aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                },
            };
            let mut view: VkImageView = 0;
            let vres = unsafe { (self.fns.create_image_view)(self.device, &vci, null(), &mut view) };
            if vres != VK_SUCCESS {
                return Err(HalError::Backend(format!("vkCreateImageView: {vres}")));
            }
            views.push(view);
        }

        self.swapchain = swapchain;
        self.images = images;
        self.views = views;
        self.width = extent.width;
        self.height = extent.height;
        Ok(())
    }
}

impl Drop for VulkanSwapchainRenderer {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
        }
        for i in 0..MAX_FRAMES_IN_FLIGHT {
            unsafe {
                (self.fns.destroy_fence)(self.device, self.in_flight[i], null());
                (self.fns.destroy_sem)(self.device, self.render_done[i], null());
                (self.fns.destroy_sem)(self.device, self.img_avail[i], null());
            }
        }
        unsafe {
            (self.fns.destroy_pool)(self.device, self.cmd_pool, null());
        }
        self.destroy_swapchain_objects();
        unsafe {
            (self.fns.destroy_device)(self.device, null());
            (self.fns.destroy_surface)(self.instance, self.surface, null());
            (self.fns.destroy_instance)(self.instance, null());
            FreeLibrary(self.lib);
        }
    }
}

impl GfxSwapchain for VulkanSwapchainRenderer {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn buffer_count(&self) -> u32 {
        self.images.len() as u32
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        self.recreate_swapchain(width.max(1), height.max(1))
    }
}

impl GfxRenderer for VulkanSwapchainRenderer {
    fn backend_kind(&self) -> BackendKind {
        BackendKind::Vulkan
    }

    fn gpu_name(&self) -> &str {
        &self.gpu_name
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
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
            let mut lb = 0u64;
            let mut lu = 0u64;
            let mut sb = 0u64;
            let mut su = 0u64;
            for i in 0..props2.memory_properties.memory_heap_count.min(16) as usize {
                if (props2.memory_properties.memory_heaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) != 0 {
                    lb = lb.max(budget.heap_budget[i]);
                    lu = lu.max(budget.heap_usage[i]);
                } else {
                    sb = sb.max(budget.heap_budget[i]);
                    su = su.max(budget.heap_usage[i]);
                }
            }
            return Ok(MemoryBudgetInfo {
                local_budget_bytes: lb,
                local_usage_bytes: lu,
                shared_budget_bytes: sb,
                shared_usage_bytes: su,
            });
        }
        Ok(MemoryBudgetInfo::default())
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        GfxSwapchain::resize(self, width, height)
    }

    fn render_clear_frame(&mut self, clear_color: [f32; 4]) -> Result<FramePresentReport, HalError> {
        let t0 = Instant::now();
        let slot = self.frame_slot;
        let fence = self.in_flight[slot];
        let avail = self.img_avail[slot];
        let done = self.render_done[slot];
        let cmd = self.cmds[slot];

        unsafe {
            (self.fns.wait_fences)(self.device, 1, &fence, 1, 5_000_000_000);
        }

        let mut img_idx = 0u32;
        let ares = unsafe {
            (self.fns.acquire_next_image)(
                self.device,
                self.swapchain,
                5_000_000_000,
                avail,
                0,
                &mut img_idx,
            )
        };
        if ares == VK_ERROR_OUT_OF_DATE_KHR {
            return Err(HalError::SwapchainOutOfDate);
        }
        if ares != VK_SUCCESS && ares != VK_SUBOPTIMAL_KHR {
            return Err(HalError::Backend(format!("vkAcquireNextImageKHR: {ares}")));
        }

        unsafe {
            (self.fns.reset_fences)(self.device, 1, &fence);
            (self.fns.reset_cmd)(cmd, 0);
            (self.fns.begin_cmd)(
                cmd,
                &VkCommandBufferBeginInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                    p_inheritance_info: null(),
                },
            );

            let range = VkImageSubresourceRange {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                base_mip_level: 0,
                level_count: 1,
                base_array_layer: 0,
                layer_count: 1,
            };
            let image = self.images[img_idx as usize];
            let to_clear = VkImageMemoryBarrier {
                s_type: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                p_next: null(),
                src_access_mask: 0,
                dst_access_mask: VK_ACCESS_TRANSFER_WRITE_BIT,
                old_layout: VK_IMAGE_LAYOUT_UNDEFINED,
                new_layout: VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                src_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                dst_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                image,
                subresource_range: range,
            };
            (self.fns.cmd_barrier)(
                cmd,
                VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                VK_PIPELINE_STAGE_TRANSFER_BIT,
                0,
                0,
                null(),
                0,
                null(),
                1,
                &to_clear,
            );

            let clear_val = VkClearColorValue {
                float32: clear_color,
            };
            (self.fns.cmd_clear_color)(
                cmd,
                image,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                &clear_val,
                1,
                &range,
            );

            let to_present = VkImageMemoryBarrier {
                s_type: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                p_next: null(),
                src_access_mask: VK_ACCESS_TRANSFER_WRITE_BIT,
                dst_access_mask: 0,
                old_layout: VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                new_layout: VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                src_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                dst_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                image,
                subresource_range: range,
            };
            (self.fns.cmd_barrier)(
                cmd,
                VK_PIPELINE_STAGE_TRANSFER_BIT,
                VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
                0,
                0,
                null(),
                0,
                null(),
                1,
                &to_present,
            );
            (self.fns.end_cmd)(cmd);

            let wait_stage = VK_PIPELINE_STAGE_TRANSFER_BIT;
            let submit = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_count: 1,
                p_wait_semaphores: &avail,
                p_wait_dst_stage_mask: &wait_stage,
                command_buffer_count: 1,
                p_command_buffers: &cmd,
                signal_semaphore_count: 1,
                p_signal_semaphores: &done,
            };
            let sres = (self.fns.queue_submit)(self.queue, 1, &submit, fence);
            if sres != VK_SUCCESS {
                return Err(HalError::Backend(format!("vkQueueSubmit(present): {sres}")));
            }

            let present = VkPresentInfoKHR {
                s_type: VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
                p_next: null(),
                wait_semaphore_count: 1,
                p_wait_semaphores: &done,
                swapchain_count: 1,
                p_swapchains: &self.swapchain,
                p_image_indices: &img_idx,
                p_results: null_mut(),
            };
            let pres = (self.fns.queue_present)(self.queue, &present);
            if pres == VK_ERROR_OUT_OF_DATE_KHR {
                return Err(HalError::SwapchainOutOfDate);
            }
            if pres != VK_SUCCESS && pres != VK_SUBOPTIMAL_KHR {
                return Err(HalError::Backend(format!("vkQueuePresentKHR: {pres}")));
            }
        }

        self.frame_slot = (self.frame_slot + 1) % MAX_FRAMES_IN_FLIGHT;
        self.frame_index += 1;

        Ok(FramePresentReport {
            frame_index: self.frame_index,
            backend: BackendKind::Vulkan,
            gpu_name: self.gpu_name.clone(),
            width: self.width,
            height: self.height,
            frame_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn wait_idle(&mut self) -> Result<(), HalError> {
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
        }
        Ok(())
    }
}
