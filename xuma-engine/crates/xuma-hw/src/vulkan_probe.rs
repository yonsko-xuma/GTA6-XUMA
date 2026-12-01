//! Dynamic Vulkan 1.x capability probe via `vulkan-1.dll` (zero static Vulkan SDK dependency).
//!
//! Loads `vulkan-1.dll` dynamically, creates a minimal `VkInstance`, queries physical
//! device properties, memory heaps (detecting `DEVICE_LOCAL | HOST_VISIBLE` ReBAR),
//! queue families (Graphics / Async Compute / Dedicated Transfer), and device extensions,
//! then cleanly destroys the instance and unloads the library.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::{VulkanProfile, vk_version_major, vk_version_minor, vk_version_patch};

type VkResult = i32;
type VkBool32 = u32;
type VkInstance = *mut c_void;
type VkPhysicalDevice = *mut c_void;
type PfnVoidFunction = unsafe extern "system" fn();

const VK_SUCCESS: VkResult = 0;
const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
const VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: u32 = 2;

const VK_QUEUE_GRAPHICS_BIT: u32 = 0x1;
const VK_QUEUE_COMPUTE_BIT: u32 = 0x2;
const VK_QUEUE_TRANSFER_BIT: u32 = 0x4;

const VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 0x1;
const VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT: u32 = 0x2;
const VK_MEMORY_HEAP_DEVICE_LOCAL_BIT: u32 = 0x1;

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
    // Remaining `limits` and `sparseProperties` padded generously to avoid under-allocation.
    _rest: [u8; 1024],
}

#[repr(C)]
struct VkPhysicalDeviceFeatures {
    robust_buffer_access: VkBool32,
    full_draw_index_uint32: VkBool32,
    image_cube_array: VkBool32,
    independent_blend: VkBool32,
    geometry_shader: VkBool32,
    tessellation_shader: VkBool32,
    sample_rate_shading: VkBool32,
    dual_src_blend: VkBool32,
    logic_op: VkBool32,
    multi_draw_indirect: VkBool32,
    draw_indirect_first_instance: VkBool32,
    depth_clamp: VkBool32,
    depth_bias_clamp: VkBool32,
    fill_mode_non_solid: VkBool32,
    depth_bounds: VkBool32,
    wide_lines: VkBool32,
    large_points: VkBool32,
    alpha_to_one: VkBool32,
    multi_viewport: VkBool32,
    sampler_anisotropy: VkBool32,
    texture_compression_etc2: VkBool32,
    texture_compression_astc_ldr: VkBool32,
    texture_compression_bc: VkBool32,
    occlusion_query_precise: VkBool32,
    pipeline_statistics_query: VkBool32,
    vertex_pipeline_stores_and_atomics: VkBool32,
    fragment_stores_and_atomics: VkBool32,
    shader_tessellation_and_geometry_point_size: VkBool32,
    shader_image_gather_extended: VkBool32,
    shader_storage_image_extended_formats: VkBool32,
    shader_storage_image_multisample: VkBool32,
    shader_storage_image_read_without_format: VkBool32,
    shader_storage_image_write_without_format: VkBool32,
    shader_uniform_buffer_array_dynamic_indexing: VkBool32,
    shader_sampled_image_array_dynamic_indexing: VkBool32,
    shader_storage_buffer_array_dynamic_indexing: VkBool32,
    shader_storage_image_array_dynamic_indexing: VkBool32,
    shader_clip_distance: VkBool32,
    shader_cull_distance: VkBool32,
    shader_float64: VkBool32,
    shader_int64: VkBool32,
    shader_int16: VkBool32,
    shader_resource_residency: VkBool32,
    shader_resource_min_lod: VkBool32,
    sparse_binding: VkBool32,
    sparse_residency_buffer: VkBool32,
    sparse_residency_image_2d: VkBool32,
    sparse_residency_image_3d: VkBool32,
    sparse_residency_2_samples: VkBool32,
    sparse_residency_4_samples: VkBool32,
    sparse_residency_8_samples: VkBool32,
    sparse_residency_16_samples: VkBool32,
    sparse_residency_aliased: VkBool32,
    variable_multisample_rate: VkBool32,
    inherited_queries: VkBool32,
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
const _: () = assert!(std::mem::offset_of!(VkPhysicalDeviceMemoryProperties, memory_heaps) == 264);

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
#[derive(Clone, Copy)]
struct VkExtensionProperties {
    extension_name: [c_char; 256],
    spec_version: u32,
}

type PfnGetInstanceProcAddr =
    unsafe extern "system" fn(VkInstance, *const c_char) -> Option<PfnVoidFunction>;
type PfnCreateInstance =
    unsafe extern "system" fn(*const VkInstanceCreateInfo, *const c_void, *mut VkInstance) -> VkResult;
type PfnDestroyInstance = unsafe extern "system" fn(VkInstance, *const c_void);
type PfnEnumeratePhysicalDevices =
    unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> VkResult;
type PfnGetPhysicalDeviceProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties);
type PfnGetPhysicalDeviceFeatures =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceFeatures);
type PfnGetPhysicalDeviceMemoryProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties);
type PfnGetPhysicalDeviceQueueFamilyProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut u32, *mut VkQueueFamilyProperties);
type PfnEnumerateDeviceExtensionProperties = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const c_char,
    *mut u32,
    *mut VkExtensionProperties,
) -> VkResult;

pub(crate) fn probe_vulkan() -> VulkanProfile {
    match probe_inner() {
        Ok(p) => p,
        Err(e) => VulkanProfile {
            available: false,
            error: Some(e),
            ..Default::default()
        },
    }
}

fn probe_inner() -> Result<VulkanProfile, String> {
    let dll_name: Vec<u16> = "vulkan-1.dll\0".encode_utf16().collect();
    // SAFETY: standard Win32 LoadLibraryW with null-terminated UTF-16 name.
    let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if module.is_null() {
        return Err("vulkan-1.dll not found".to_string());
    }

    struct LibGuard(*mut c_void);
    impl Drop for LibGuard {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    let _lib_guard = LibGuard(module);

    let raw_gipa = unsafe { GetProcAddress(module, c"vkGetInstanceProcAddr".as_ptr().cast()) }
        .ok_or_else(|| "vkGetInstanceProcAddr missing in vulkan-1.dll".to_string())?;
    let get_proc: PfnGetInstanceProcAddr = unsafe { std::mem::transmute(raw_gipa) };

    let create_instance: PfnCreateInstance = unsafe {
        let f = get_proc(null_mut(), c"vkCreateInstance".as_ptr())
            .ok_or_else(|| "vkCreateInstance missing".to_string())?;
        std::mem::transmute(f)
    };

    let app_info = VkApplicationInfo {
        s_type: VK_STRUCTURE_TYPE_APPLICATION_INFO,
        p_next: null(),
        p_application_name: c"xuma-hw".as_ptr(),
        application_version: 1,
        p_engine_name: c"XUMA".as_ptr(),
        engine_version: 1,
        api_version: (1 << 22) | (3 << 12), // Request Vulkan 1.3
    };
    let create_info = VkInstanceCreateInfo {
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
    let res = unsafe { create_instance(&create_info, null(), &mut instance) };
    if res != VK_SUCCESS || instance.is_null() {
        return Err(format!("vkCreateInstance failed with VkResult {res}"));
    }

    let destroy_instance: PfnDestroyInstance = unsafe {
        let f = get_proc(instance, c"vkDestroyInstance".as_ptr())
            .ok_or_else(|| "vkDestroyInstance missing".to_string())?;
        std::mem::transmute(f)
    };

    struct InstanceGuard(VkInstance, PfnDestroyInstance);
    impl Drop for InstanceGuard {
        fn drop(&mut self) {
            unsafe { (self.1)(self.0, null()) };
        }
    }
    let _inst_guard = InstanceGuard(instance, destroy_instance);

    let enum_devices: PfnEnumeratePhysicalDevices = unsafe {
        let f = get_proc(instance, c"vkEnumeratePhysicalDevices".as_ptr())
            .ok_or_else(|| "vkEnumeratePhysicalDevices missing".to_string())?;
        std::mem::transmute(f)
    };
    let get_props: PfnGetPhysicalDeviceProperties = unsafe {
        let f = get_proc(instance, c"vkGetPhysicalDeviceProperties".as_ptr())
            .ok_or_else(|| "vkGetPhysicalDeviceProperties missing".to_string())?;
        std::mem::transmute(f)
    };
    let get_feats: PfnGetPhysicalDeviceFeatures = unsafe {
        let f = get_proc(instance, c"vkGetPhysicalDeviceFeatures".as_ptr())
            .ok_or_else(|| "vkGetPhysicalDeviceFeatures missing".to_string())?;
        std::mem::transmute(f)
    };
    let get_mem: PfnGetPhysicalDeviceMemoryProperties = unsafe {
        let f = get_proc(instance, c"vkGetPhysicalDeviceMemoryProperties".as_ptr())
            .ok_or_else(|| "vkGetPhysicalDeviceMemoryProperties missing".to_string())?;
        std::mem::transmute(f)
    };
    let get_queues: PfnGetPhysicalDeviceQueueFamilyProperties = unsafe {
        let f = get_proc(instance, c"vkGetPhysicalDeviceQueueFamilyProperties".as_ptr())
            .ok_or_else(|| "vkGetPhysicalDeviceQueueFamilyProperties missing".to_string())?;
        std::mem::transmute(f)
    };
    let enum_exts: PfnEnumerateDeviceExtensionProperties = unsafe {
        let f = get_proc(instance, c"vkEnumerateDeviceExtensionProperties".as_ptr())
            .ok_or_else(|| "vkEnumerateDeviceExtensionProperties missing".to_string())?;
        std::mem::transmute(f)
    };

    let mut count = 0u32;
    if unsafe { enum_devices(instance, &mut count, null_mut()) } != VK_SUCCESS || count == 0 {
        return Err("no Vulkan physical devices found".to_string());
    }
    let mut devices = vec![null_mut(); count as usize];
    if unsafe { enum_devices(instance, &mut count, devices.as_mut_ptr()) } != VK_SUCCESS {
        return Err("vkEnumeratePhysicalDevices failed".to_string());
    }

    // Pick best physical device (prefer discrete GPU, then highest dedicated VRAM).
    let mut best: Option<(VkPhysicalDevice, VkPhysicalDeviceProperties, u64)> = None;
    for dev in devices {
        let mut props: VkPhysicalDeviceProperties = unsafe { std::mem::zeroed() };
        unsafe { get_props(dev, &mut props) };
        let mut mem: VkPhysicalDeviceMemoryProperties = unsafe { std::mem::zeroed() };
        unsafe { get_mem(dev, &mut mem) };

        let vram = (0..mem.memory_heap_count.min(16) as usize)
            .filter(|&i| (mem.memory_heaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) != 0)
            .map(|i| mem.memory_heaps[i].size)
            .max()
            .unwrap_or(0);

        let is_better = match &best {
            None => true,
            Some((_, prev, prev_vram)) => {
                let cur_disc = props.device_type == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
                let prev_disc = prev.device_type == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU;
                (cur_disc && !prev_disc) || (cur_disc == prev_disc && vram > *prev_vram)
            }
        };
        if is_better {
            best = Some((dev, props, vram));
        }
    }

    let (dev, props, dedicated_vram_bytes) =
        best.ok_or_else(|| "failed to select Vulkan physical device".to_string())?;

    let device_name = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }
        .to_string_lossy()
        .into_owned();

    let mut feats: VkPhysicalDeviceFeatures = unsafe { std::mem::zeroed() };
    unsafe { get_feats(dev, &mut feats) };

    let mut mem: VkPhysicalDeviceMemoryProperties = unsafe { std::mem::zeroed() };
    unsafe { get_mem(dev, &mut mem) };

    // Detect ReBAR heap: memory type with BOTH DEVICE_LOCAL and HOST_VISIBLE.
    let mut rebar_heap_bytes = 0u64;
    for i in 0..mem.memory_type_count.min(32) as usize {
        let flags = mem.memory_types[i].property_flags;
        if (flags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT) != 0
            && (flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) != 0
        {
            let h = mem.memory_types[i].heap_index as usize;
            if h < mem.memory_heap_count.min(16) as usize {
                rebar_heap_bytes = rebar_heap_bytes.max(mem.memory_heaps[h].size);
            }
        }
    }

    let mut q_count = 0u32;
    unsafe { get_queues(dev, &mut q_count, null_mut()) };
    let mut queues = vec![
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
    if q_count > 0 {
        unsafe { get_queues(dev, &mut q_count, queues.as_mut_ptr()) };
    }

    let mut graphics_queues = 0u32;
    let mut async_compute_queues = 0u32;
    let mut dedicated_transfer_queues = 0u32;
    for q in &queues {
        let gfx = (q.queue_flags & VK_QUEUE_GRAPHICS_BIT) != 0;
        let cmp = (q.queue_flags & VK_QUEUE_COMPUTE_BIT) != 0;
        let xfr = (q.queue_flags & VK_QUEUE_TRANSFER_BIT) != 0;
        if gfx {
            graphics_queues += q.queue_count;
        } else if cmp {
            async_compute_queues += q.queue_count;
        } else if xfr {
            dedicated_transfer_queues += q.queue_count;
        }
    }

    let mut ext_count = 0u32;
    let mut ext_memory_budget = false;
    let mut ext_timeline_semaphore = false;
    let mut ext_synchronization2 = false;
    let mut ext_dynamic_rendering = false;
    let mut ext_descriptor_indexing = false;
    let mut ext_descriptor_buffer = false;
    let mut ext_graphics_pipeline_library = false;
    let mut ext_acceleration_structure = false;
    let mut ext_ray_tracing_pipeline = false;
    let mut ext_ray_query = false;
    let mut ext_deferred_host_operations = false;
    let mut ext_buffer_device_address = false;

    if unsafe { enum_exts(dev, null(), &mut ext_count, null_mut()) } == VK_SUCCESS && ext_count > 0 {
        let mut exts = vec![
            VkExtensionProperties {
                extension_name: [0; 256],
                spec_version: 0,
            };
            ext_count as usize
        ];
        if unsafe { enum_exts(dev, null(), &mut ext_count, exts.as_mut_ptr()) } == VK_SUCCESS {
            for e in &exts {
                let name = unsafe { CStr::from_ptr(e.extension_name.as_ptr()) }.to_string_lossy();
                match name.as_ref() {
                    "VK_EXT_memory_budget" => ext_memory_budget = true,
                    "VK_KHR_timeline_semaphore" => ext_timeline_semaphore = true,
                    "VK_KHR_synchronization2" => ext_synchronization2 = true,
                    "VK_KHR_dynamic_rendering" => ext_dynamic_rendering = true,
                    "VK_EXT_descriptor_indexing" => ext_descriptor_indexing = true,
                    "VK_EXT_descriptor_buffer" => ext_descriptor_buffer = true,
                    "VK_EXT_graphics_pipeline_library" => ext_graphics_pipeline_library = true,
                    "VK_KHR_acceleration_structure" => ext_acceleration_structure = true,
                    "VK_KHR_ray_tracing_pipeline" => ext_ray_tracing_pipeline = true,
                    "VK_KHR_ray_query" => ext_ray_query = true,
                    "VK_KHR_deferred_host_operations" => ext_deferred_host_operations = true,
                    "VK_KHR_buffer_device_address" => ext_buffer_device_address = true,
                    _ => {}
                }
            }
        }
    }

    let api_version_str = format!(
        "{}.{}.{}",
        vk_version_major(props.api_version),
        vk_version_minor(props.api_version),
        vk_version_patch(props.api_version)
    );

    Ok(VulkanProfile {
        available: true,
        api_version_raw: props.api_version,
        api_version_str,
        device_name,
        vendor_id: props.vendor_id,
        device_id: props.device_id,
        driver_version_raw: props.driver_version,
        dedicated_vram_bytes,
        rebar_heap_bytes,
        graphics_queues,
        async_compute_queues,
        dedicated_transfer_queues,
        ext_memory_budget,
        ext_timeline_semaphore,
        ext_synchronization2,
        ext_dynamic_rendering,
        ext_descriptor_indexing,
        ext_descriptor_buffer,
        ext_graphics_pipeline_library,
        ext_acceleration_structure,
        ext_ray_tracing_pipeline,
        ext_ray_query,
        ext_deferred_host_operations,
        ext_buffer_device_address,
        sparse_binding: feats.sparse_binding != 0,
        sparse_residency_image_2d: feats.sparse_residency_image_2d != 0,
        error: None,
    })
}
