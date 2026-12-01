//! XUMA Vulkan Ray Tracing Hardware Adapter (`xuma-backend-vulkan/src/rt.rs`).
//!
//! Dynamically enables `VK_KHR_acceleration_structure`, `VK_KHR_deferred_host_operations`,
//! and `VK_KHR_buffer_device_address` via `vulkan-1.dll`, builds real hardware BLAS + TLAS
//! on GPU RT Cores via `vkCmdBuildAccelerationStructuresKHR`, and measures real build/update
//! timings and VRAM consumption.

use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};
use std::time::Instant;

use xuma_hal::{BackendKind, HalError, MemoryTier};

use crate::{
    VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT,
    VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
    VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
    VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO,
    VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, VK_SEMAPHORE_TYPE_TIMELINE, VK_SUCCESS,
    VkBuffer, VkBufferCreateInfo, VkCommandBuffer, VkCommandBufferAllocateInfo,
    VkCommandBufferBeginInfo, VkCommandPool, VkCommandPoolCreateInfo, VkDevice, VkDeviceCreateInfo,
    VkDeviceMemory, VkDeviceQueueCreateInfo, VkDeviceSize, VkMemoryAllocateInfo,
    VkMemoryRequirements, VkPhysicalDeviceTimelineSemaphoreFeatures, VkQueue, VkResult,
    VkSemaphore, VkSemaphoreCreateInfo, VkSemaphoreTypeCreateInfo, VkSemaphoreWaitInfo,
    VkSubmitInfo, VkTimelineSemaphoreSubmitInfo, VulkanDevice, load_dev_fn, load_inst_fn,
};

type VkAccelerationStructureKHR = u64;
type VkDeviceAddress = u64;

const VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO: u32 = 1000060000;
const VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO: u32 = 1000244001;
const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES: u32 = 1000257000;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR: u32 = 1000150000;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR: u32 = 1000150017;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR: u32 = 1000150005;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR: u32 = 1000150004;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR: u32 = 1000150006;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR: u32 = 1000150020;
const VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR: u32 = 1000244002;
const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR: u32 = 1000150013;
const VK_STRUCTURE_TYPE_MEMORY_BARRIER: u32 = 46;

const VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT: u32 = 0x2;
const VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT: u32 = 0x0002_0000;
const VK_BUFFER_USAGE_STORAGE_BUFFER_BIT: u32 = 0x20;
const VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR: u32 = 0x0008_0000;
const VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR: u32 = 0x0010_0000;

const VK_FORMAT_R32G32B32_SFLOAT: u32 = 106;
const VK_INDEX_TYPE_NONE_KHR: u32 = 1000165000;
const VK_GEOMETRY_TYPE_TRIANGLES_KHR: u32 = 0;
const VK_GEOMETRY_TYPE_INSTANCES_KHR: u32 = 2;
const VK_GEOMETRY_OPAQUE_BIT_KHR: u32 = 0x1;
const VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR: u32 = 0;
const VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR: u32 = 1;
const VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_UPDATE_BIT_KHR: u32 = 0x1;
const VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR: u32 = 0x4;
const VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR: u32 = 0;
const VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR: u32 = 1;
const VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR: u32 = 1;

const VK_PIPELINE_STAGE_ACCELERATION_STRUCTURE_BUILD_BIT_KHR: u32 = 0x0200_0000;
const VK_ACCESS_ACCELERATION_STRUCTURE_READ_BIT_KHR: u32 = 0x0020_0000;
const VK_ACCESS_ACCELERATION_STRUCTURE_WRITE_BIT_KHR: u32 = 0x0040_0000;

#[repr(C)]
struct VkPhysicalDeviceBufferDeviceAddressFeatures {
    s_type: u32,
    p_next: *mut c_void,
    buffer_device_address: u32,
    buffer_device_address_capture_replay: u32,
    buffer_device_address_multi_device: u32,
}

#[repr(C)]
struct VkPhysicalDeviceAccelerationStructureFeaturesKHR {
    s_type: u32,
    p_next: *mut c_void,
    acceleration_structure: u32,
    acceleration_structure_capture_replay: u32,
    acceleration_structure_indirect_build: u32,
    acceleration_structure_host_commands: u32,
    descriptor_binding_acceleration_structure_update_after_bind: u32,
}

#[repr(C)]
struct VkMemoryAllocateFlagsInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    device_mask: u32,
}

#[repr(C)]
struct VkBufferDeviceAddressInfo {
    s_type: u32,
    p_next: *const c_void,
    buffer: VkBuffer,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkAccelerationStructureGeometryTrianglesDataKHR {
    s_type: u32,
    p_next: *const c_void,
    vertex_format: u32,
    vertex_data: VkDeviceAddress,
    vertex_stride: VkDeviceSize,
    max_vertex: u32,
    index_type: u32,
    index_data: VkDeviceAddress,
    transform_data: VkDeviceAddress,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkAccelerationStructureGeometryInstancesDataKHR {
    s_type: u32,
    p_next: *const c_void,
    array_of_pointers: u32,
    data: VkDeviceAddress,
}

#[repr(C)]
#[derive(Clone, Copy)]
union VkAccelerationStructureGeometryDataKHR {
    triangles: VkAccelerationStructureGeometryTrianglesDataKHR,
    instances: VkAccelerationStructureGeometryInstancesDataKHR,
}

#[repr(C)]
struct VkAccelerationStructureGeometryKHR {
    s_type: u32,
    p_next: *const c_void,
    geometry_type: u32,
    geometry: VkAccelerationStructureGeometryDataKHR,
    flags: u32,
}

#[repr(C)]
struct VkAccelerationStructureBuildGeometryInfoKHR {
    s_type: u32,
    p_next: *const c_void,
    ty: u32,
    flags: u32,
    mode: u32,
    src_as: VkAccelerationStructureKHR,
    dst_as: VkAccelerationStructureKHR,
    geometry_count: u32,
    p_geometries: *const VkAccelerationStructureGeometryKHR,
    pp_geometries: *const *const VkAccelerationStructureGeometryKHR,
    scratch_data: VkDeviceAddress,
}

#[repr(C)]
struct VkAccelerationStructureBuildSizesInfoKHR {
    s_type: u32,
    p_next: *mut c_void,
    acceleration_structure_size: VkDeviceSize,
    update_scratch_size: VkDeviceSize,
    build_scratch_size: VkDeviceSize,
}

#[repr(C)]
struct VkAccelerationStructureCreateInfoKHR {
    s_type: u32,
    p_next: *const c_void,
    create_flags: u32,
    buffer: VkBuffer,
    offset: VkDeviceSize,
    size: VkDeviceSize,
    ty: u32,
    device_address: VkDeviceAddress,
}

#[repr(C)]
struct VkAccelerationStructureBuildRangeInfoKHR {
    primitive_count: u32,
    primitive_offset: u32,
    first_vertex: u32,
    transform_offset: u32,
}

#[repr(C)]
struct VkAccelerationStructureDeviceAddressInfoKHR {
    s_type: u32,
    p_next: *const c_void,
    acceleration_structure: VkAccelerationStructureKHR,
}

#[repr(C)]
struct VkAccelerationStructureInstanceKHR {
    transform: [f32; 12],
    instance_custom_index_and_mask: u32,
    sbt_offset_and_flags: u32,
    acceleration_structure_reference: u64,
}
const _: () = assert!(size_of::<VkAccelerationStructureInstanceKHR>() == 64);

#[repr(C)]
struct VkMemoryBarrier {
    s_type: u32,
    p_next: *const c_void,
    src_access_mask: u32,
    dst_access_mask: u32,
}

type PfnGetBufferDeviceAddress =
    unsafe extern "system" fn(VkDevice, *const VkBufferDeviceAddressInfo) -> VkDeviceAddress;
type PfnGetAsBuildSizes = unsafe extern "system" fn(
    VkDevice,
    u32,
    *const VkAccelerationStructureBuildGeometryInfoKHR,
    *const u32,
    *mut VkAccelerationStructureBuildSizesInfoKHR,
);
type PfnCreateAs = unsafe extern "system" fn(
    VkDevice,
    *const VkAccelerationStructureCreateInfoKHR,
    *const c_void,
    *mut VkAccelerationStructureKHR,
) -> VkResult;
type PfnDestroyAs =
    unsafe extern "system" fn(VkDevice, VkAccelerationStructureKHR, *const c_void);
type PfnGetAsDeviceAddress = unsafe extern "system" fn(
    VkDevice,
    *const VkAccelerationStructureDeviceAddressInfoKHR,
) -> VkDeviceAddress;
type PfnCmdBuildAs = unsafe extern "system" fn(
    VkCommandBuffer,
    u32,
    *const VkAccelerationStructureBuildGeometryInfoKHR,
    *const *const VkAccelerationStructureBuildRangeInfoKHR,
);
type PfnCmdPipelineBarrier = unsafe extern "system" fn(
    VkCommandBuffer,
    u32,
    u32,
    u32,
    u32,
    *const VkMemoryBarrier,
    u32,
    *const c_void,
    u32,
    *const c_void,
);

/// Measured hardware Vulkan RT acceleration structure build & update benchmark result.
#[derive(Clone, Debug)]
pub struct HardwareBvhBench {
    pub backend: BackendKind,
    pub triangle_count: u32,
    pub instance_count: u32,
    pub blas_bytes: u64,
    pub tlas_bytes: u64,
    pub scratch_bytes: u64,
    pub bvh_build_ms: f64,
    pub bvh_update_ms: f64,
}

impl VulkanDevice {
    /// Builds a real hardware Vulkan `VK_KHR_acceleration_structure` BLAS + TLAS from `vertices_xyz`
    /// and measures both full BLAS+TLAS build time and TLAS update time on the GPU RT Cores.
    pub fn bench_vulkan_bvh(
        &self,
        vertices_xyz: &[[f32; 3]],
        instance_count: u32,
        update_iterations: usize,
    ) -> Result<HardwareBvhBench, HalError> {
        let create_dev: crate::PfnCreateDevice =
            unsafe { load_inst_fn(self.get_inst_proc, self.instance, c"vkCreateDevice") }?;
        let get_queue: crate::PfnGetDeviceQueue =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkGetDeviceQueue") }?;

        // Create a dedicated RT-extension-enabled VkDevice on the same physical device.
        let prio = 1.0f32;
        let q_ci = VkDeviceQueueCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            queue_family_index: self.gfx_family,
            queue_count: 1,
            p_queue_priorities: &prio,
        };
        let mut bda_feat = VkPhysicalDeviceBufferDeviceAddressFeatures {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES,
            p_next: null_mut(),
            buffer_device_address: 1,
            buffer_device_address_capture_replay: 0,
            buffer_device_address_multi_device: 0,
        };
        let mut as_feat = VkPhysicalDeviceAccelerationStructureFeaturesKHR {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR,
            p_next: (&raw mut bda_feat).cast(),
            acceleration_structure: 1,
            acceleration_structure_capture_replay: 0,
            acceleration_structure_indirect_build: 0,
            acceleration_structure_host_commands: 0,
            descriptor_binding_acceleration_structure_update_after_bind: 0,
        };
        let mut tl_feat = VkPhysicalDeviceTimelineSemaphoreFeatures {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
            p_next: (&raw mut as_feat).cast(),
            timeline_semaphore: 1,
        };

        let exts: [*const c_char; 3] = [
            c"VK_KHR_acceleration_structure".as_ptr(),
            c"VK_KHR_deferred_host_operations".as_ptr(),
            c"VK_KHR_buffer_device_address".as_ptr(),
        ];
        let dev_ci = VkDeviceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            p_next: (&raw mut tl_feat).cast(),
            flags: 0,
            queue_create_info_count: 1,
            p_queue_create_infos: &q_ci,
            enabled_layer_count: 0,
            pp_enabled_layer_names: null(),
            enabled_extension_count: exts.len() as u32,
            pp_enabled_extension_names: exts.as_ptr(),
            p_enabled_features: null(),
        };

        let mut rt_dev: VkDevice = null_mut();
        let res = unsafe { create_dev(self.phys, &dev_ci, null(), &mut rt_dev) };
        if res != VK_SUCCESS || rt_dev.is_null() {
            return Err(HalError::Backend(format!(
                "vkCreateDevice(VK_KHR_acceleration_structure): {res}"
            )));
        }

        let mut rt_queue: VkQueue = null_mut();
        unsafe { get_queue(rt_dev, self.gfx_family, 0, &mut rt_queue) };

        let get_bda: PfnGetBufferDeviceAddress =
            unsafe { load_dev_fn(self.get_dev_proc, rt_dev, c"vkGetBufferDeviceAddress") }?;
        let get_as_sizes: PfnGetAsBuildSizes = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                rt_dev,
                c"vkGetAccelerationStructureBuildSizesKHR",
            )
        }?;
        let create_as: PfnCreateAs = unsafe {
            load_dev_fn(self.get_dev_proc, rt_dev, c"vkCreateAccelerationStructureKHR")
        }?;
        let destroy_as: PfnDestroyAs = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                rt_dev,
                c"vkDestroyAccelerationStructureKHR",
            )
        }?;
        let get_as_addr: PfnGetAsDeviceAddress = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                rt_dev,
                c"vkGetAccelerationStructureDeviceAddressKHR",
            )
        }?;
        let cmd_build_as: PfnCmdBuildAs = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                rt_dev,
                c"vkCmdBuildAccelerationStructuresKHR",
            )
        }?;
        let cmd_barrier: PfnCmdPipelineBarrier =
            unsafe { load_dev_fn(self.get_dev_proc, rt_dev, c"vkCmdPipelineBarrier") }?;

        // Helper to allocate a BDA-enabled buffer on `rt_dev`.
        let alloc_bda_buf = |size: u64, usage: u32, host_vis: bool| -> Result<(VkBuffer, VkDeviceMemory, VkDeviceAddress), HalError> {
            let bci = VkBufferCreateInfo {
                s_type: crate::VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
                p_next: null(),
                flags: 0,
                size: size.max(256),
                usage: usage | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT,
                sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
                queue_family_index_count: 0,
                p_queue_family_indices: null(),
            };
            let mut buf: VkBuffer = 0;
            if unsafe { (self.fns.create_buffer)(rt_dev, &bci, null(), &mut buf) } != VK_SUCCESS {
                return Err(HalError::OutOfMemory { requested: size, tier: MemoryTier::LocalVram });
            }
            let mut reqs = VkMemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0, _pad: 0 };
            unsafe { (self.fns.get_buf_reqs)(rt_dev, buf, &mut reqs) };
            let (req_flags, avoid_flags) = if host_vis {
                (VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, 0)
            } else {
                (VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)
            };
            let mem_idx = self.find_memory_type(reqs.memory_type_bits, req_flags, avoid_flags)
                .ok_or(HalError::OutOfMemory { requested: size, tier: MemoryTier::LocalVram })?;
            let flags_info = VkMemoryAllocateFlagsInfo {
                s_type: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
                p_next: null(),
                flags: VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT,
                device_mask: 0,
            };
            let mai = VkMemoryAllocateInfo {
                s_type: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                p_next: (&raw const flags_info).cast(),
                allocation_size: reqs.size,
                memory_type_index: mem_idx,
            };
            let mut mem: VkDeviceMemory = 0;
            if unsafe { (self.fns.alloc_mem)(rt_dev, &mai, null(), &mut mem) } != VK_SUCCESS {
                unsafe { (self.fns.destroy_buffer)(rt_dev, buf, null()) };
                return Err(HalError::OutOfMemory { requested: size, tier: MemoryTier::LocalVram });
            }
            unsafe { (self.fns.bind_buf_mem)(rt_dev, buf, mem, 0) };
            let bda_info = VkBufferDeviceAddressInfo {
                s_type: VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO,
                p_next: null(),
                buffer: buf,
            };
            let addr = unsafe { get_bda(rt_dev, &bda_info) };
            Ok((buf, mem, addr))
        };

        let tri_count = (vertices_xyz.len() / 3) as u32;
        let vb_bytes = (vertices_xyz.len() * 12) as u64;
        let (vb, vb_mem, vb_addr) = alloc_bda_buf(
            vb_bytes,
            VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR,
            true,
        )?;
        unsafe {
            let mut ptr: *mut c_void = null_mut();
            (self.fns.map_mem)(rt_dev, vb_mem, 0, vb_bytes, 0, &mut ptr);
            std::ptr::copy_nonoverlapping(vertices_xyz.as_ptr().cast::<u8>(), ptr.cast::<u8>(), vb_bytes as usize);
            (self.fns.unmap_mem)(rt_dev, vb_mem);
        }

        let blas_geom = VkAccelerationStructureGeometryKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
            p_next: null(),
            geometry_type: VK_GEOMETRY_TYPE_TRIANGLES_KHR,
            geometry: VkAccelerationStructureGeometryDataKHR {
                triangles: VkAccelerationStructureGeometryTrianglesDataKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR,
                    p_next: null(),
                    vertex_format: VK_FORMAT_R32G32B32_SFLOAT,
                    vertex_data: vb_addr,
                    vertex_stride: 12,
                    max_vertex: vertices_xyz.len().saturating_sub(1) as u32,
                    index_type: VK_INDEX_TYPE_NONE_KHR,
                    index_data: 0,
                    transform_data: 0,
                },
            },
            flags: VK_GEOMETRY_OPAQUE_BIT_KHR,
        };
        let mut blas_bgi = VkAccelerationStructureBuildGeometryInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
            p_next: null(),
            ty: VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
            flags: VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR,
            mode: VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
            src_as: 0,
            dst_as: 0,
            geometry_count: 1,
            p_geometries: &blas_geom,
            pp_geometries: null(),
            scratch_data: 0,
        };
        let mut blas_sizes = VkAccelerationStructureBuildSizesInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
            p_next: null_mut(),
            acceleration_structure_size: 0,
            update_scratch_size: 0,
            build_scratch_size: 0,
        };
        unsafe {
            get_as_sizes(
                rt_dev,
                VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR,
                &blas_bgi,
                &tri_count,
                &mut blas_sizes,
            );
        }

        let (blas_buf, blas_mem, _) = alloc_bda_buf(
            blas_sizes.acceleration_structure_size,
            VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR,
            false,
        )?;
        let blas_ci = VkAccelerationStructureCreateInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
            p_next: null(),
            create_flags: 0,
            buffer: blas_buf,
            offset: 0,
            size: blas_sizes.acceleration_structure_size,
            ty: VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR,
            device_address: 0,
        };
        let mut blas_handle: VkAccelerationStructureKHR = 0;
        unsafe { create_as(rt_dev, &blas_ci, null(), &mut blas_handle) };
        let blas_addr = unsafe {
            get_as_addr(
                rt_dev,
                &VkAccelerationStructureDeviceAddressInfoKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR,
                    p_next: null(),
                    acceleration_structure: blas_handle,
                },
            )
        };

        let inst_count = instance_count.max(1);
        let inst_bytes = (inst_count as u64) * 64;
        let (inst_buf, inst_mem, inst_addr) = alloc_bda_buf(
            inst_bytes,
            VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR,
            true,
        )?;
        unsafe {
            let mut ptr: *mut c_void = null_mut();
            (self.fns.map_mem)(rt_dev, inst_mem, 0, inst_bytes, 0, &mut ptr);
            let slice = std::slice::from_raw_parts_mut(
                ptr.cast::<VkAccelerationStructureInstanceKHR>(),
                inst_count as usize,
            );
            for (i, inst) in slice.iter_mut().enumerate() {
                *inst = VkAccelerationStructureInstanceKHR {
                    transform: [
                        1.0, 0.0, 0.0, (i as f32) * 2.0,
                        0.0, 1.0, 0.0, 0.0,
                        0.0, 0.0, 1.0, 0.0,
                    ],
                    instance_custom_index_and_mask: (i as u32 & 0x00FF_FFFF) | (0xFF << 24),
                    sbt_offset_and_flags: 0,
                    acceleration_structure_reference: blas_addr,
                };
            }
            (self.fns.unmap_mem)(rt_dev, inst_mem);
        }

        let tlas_geom = VkAccelerationStructureGeometryKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
            p_next: null(),
            geometry_type: VK_GEOMETRY_TYPE_INSTANCES_KHR,
            geometry: VkAccelerationStructureGeometryDataKHR {
                instances: VkAccelerationStructureGeometryInstancesDataKHR {
                    s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR,
                    p_next: null(),
                    array_of_pointers: 0,
                    data: inst_addr,
                },
            },
            flags: VK_GEOMETRY_OPAQUE_BIT_KHR,
        };
        let mut tlas_bgi = VkAccelerationStructureBuildGeometryInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
            p_next: null(),
            ty: VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
            flags: VK_BUILD_ACCELERATION_STRUCTURE_ALLOW_UPDATE_BIT_KHR
                | VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR,
            mode: VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR,
            src_as: 0,
            dst_as: 0,
            geometry_count: 1,
            p_geometries: &tlas_geom,
            pp_geometries: null(),
            scratch_data: 0,
        };
        let mut tlas_sizes = VkAccelerationStructureBuildSizesInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR,
            p_next: null_mut(),
            acceleration_structure_size: 0,
            update_scratch_size: 0,
            build_scratch_size: 0,
        };
        unsafe {
            get_as_sizes(
                rt_dev,
                VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR,
                &tlas_bgi,
                &inst_count,
                &mut tlas_sizes,
            );
        }

        let (tlas_buf, tlas_mem, _) = alloc_bda_buf(
            tlas_sizes.acceleration_structure_size,
            VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR,
            false,
        )?;
        let tlas_ci = VkAccelerationStructureCreateInfoKHR {
            s_type: VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
            p_next: null(),
            create_flags: 0,
            buffer: tlas_buf,
            offset: 0,
            size: tlas_sizes.acceleration_structure_size,
            ty: VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR,
            device_address: 0,
        };
        let mut tlas_handle: VkAccelerationStructureKHR = 0;
        unsafe { create_as(rt_dev, &tlas_ci, null(), &mut tlas_handle) };

        let scratch_bytes = blas_sizes
            .build_scratch_size
            .max(tlas_sizes.build_scratch_size)
            .max(tlas_sizes.update_scratch_size)
            .max(256);
        let (scratch_buf, scratch_mem, scratch_addr) =
            alloc_bda_buf(scratch_bytes, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, false)?;

        blas_bgi.dst_as = blas_handle;
        blas_bgi.scratch_data = scratch_addr;
        tlas_bgi.dst_as = tlas_handle;
        tlas_bgi.scratch_data = scratch_addr;

        // Command pool, buffer & timeline semaphore on `rt_dev`.
        let mut pool: VkCommandPool = 0;
        unsafe {
            (self.fns.create_pool)(
                rt_dev,
                &VkCommandPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                    queue_family_index: self.gfx_family,
                },
                null(),
                &mut pool,
            );
        }
        let mut cmd: VkCommandBuffer = null_mut();
        unsafe {
            (self.fns.alloc_cmds)(
                rt_dev,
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
        let sem_type = VkSemaphoreTypeCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            p_next: null(),
            semaphore_type: VK_SEMAPHORE_TYPE_TIMELINE,
            initial_value: 0,
        };
        let mut sem: VkSemaphore = 0;
        unsafe {
            (self.fns.create_sem)(
                rt_dev,
                &VkSemaphoreCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
                    p_next: (&raw const sem_type).cast(),
                    flags: 0,
                },
                null(),
                &mut sem,
            );
        }

        let blas_range = VkAccelerationStructureBuildRangeInfoKHR {
            primitive_count: tri_count,
            primitive_offset: 0,
            first_vertex: 0,
            transform_offset: 0,
        };
        let tlas_range = VkAccelerationStructureBuildRangeInfoKHR {
            primitive_count: inst_count,
            primitive_offset: 0,
            first_vertex: 0,
            transform_offset: 0,
        };
        let blas_range_ptr: *const VkAccelerationStructureBuildRangeInfoKHR = &blas_range;
        let tlas_range_ptr: *const VkAccelerationStructureBuildRangeInfoKHR = &tlas_range;

        // 1. Measure full BLAS + TLAS build
        let t0 = Instant::now();
        let val1 = 1u64;
        unsafe {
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
            cmd_build_as(cmd, 1, &blas_bgi, &blas_range_ptr);
            let barrier = VkMemoryBarrier {
                s_type: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
                p_next: null(),
                src_access_mask: VK_ACCESS_ACCELERATION_STRUCTURE_WRITE_BIT_KHR,
                dst_access_mask: VK_ACCESS_ACCELERATION_STRUCTURE_READ_BIT_KHR
                    | VK_ACCESS_ACCELERATION_STRUCTURE_WRITE_BIT_KHR,
            };
            cmd_barrier(
                cmd,
                VK_PIPELINE_STAGE_ACCELERATION_STRUCTURE_BUILD_BIT_KHR,
                VK_PIPELINE_STAGE_ACCELERATION_STRUCTURE_BUILD_BIT_KHR,
                0,
                1,
                &barrier,
                0,
                null(),
                0,
                null(),
            );
            cmd_build_as(cmd, 1, &tlas_bgi, &tlas_range_ptr);
            (self.fns.end_cmd)(cmd);

            let tl_sub = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                p_next: null(),
                wait_semaphore_value_count: 0,
                p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1,
                p_signal_semaphore_values: &val1,
            };
            (self.fns.queue_submit)(
                rt_queue,
                1,
                &VkSubmitInfo {
                    s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                    p_next: (&raw const tl_sub).cast(),
                    wait_semaphore_count: 0,
                    p_wait_semaphores: null(),
                    p_wait_dst_stage_mask: null(),
                    command_buffer_count: 1,
                    p_command_buffers: &cmd,
                    signal_semaphore_count: 1,
                    p_signal_semaphores: &sem,
                },
                0,
            );
            (self.fns.wait_sems)(
                rt_dev,
                &VkSemaphoreWaitInfo {
                    s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
                    p_next: null(),
                    flags: 0,
                    semaphore_count: 1,
                    p_semaphores: &sem,
                    p_values: &val1,
                },
                5_000_000_000,
            );
        }
        let bvh_build_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // 2. Measure TLAS update/refit iterations
        let iters = update_iterations.max(4);
        tlas_bgi.mode = VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR;
        tlas_bgi.src_as = tlas_handle;
        let t_upd = Instant::now();
        for i in 0..iters {
            let fval = (i + 2) as u64;
            unsafe {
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
                cmd_build_as(cmd, 1, &tlas_bgi, &tlas_range_ptr);
                (self.fns.end_cmd)(cmd);

                let tl_sub = VkTimelineSemaphoreSubmitInfo {
                    s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
                    p_next: null(),
                    wait_semaphore_value_count: 0,
                    p_wait_semaphore_values: null(),
                    signal_semaphore_value_count: 1,
                    p_signal_semaphore_values: &fval,
                };
                (self.fns.queue_submit)(
                    rt_queue,
                    1,
                    &VkSubmitInfo {
                        s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                        p_next: (&raw const tl_sub).cast(),
                        wait_semaphore_count: 0,
                        p_wait_semaphores: null(),
                        p_wait_dst_stage_mask: null(),
                        command_buffer_count: 1,
                        p_command_buffers: &cmd,
                        signal_semaphore_count: 1,
                        p_signal_semaphores: &sem,
                    },
                    0,
                );
                (self.fns.wait_sems)(
                    rt_dev,
                    &VkSemaphoreWaitInfo {
                        s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
                        p_next: null(),
                        flags: 0,
                        semaphore_count: 1,
                        p_semaphores: &sem,
                        p_values: &fval,
                    },
                    5_000_000_000,
                );
            }
        }
        let bvh_update_ms = (t_upd.elapsed().as_secs_f64() * 1000.0) / (iters as f64);

        // Clean reverse teardown
        unsafe {
            let _ = (self.fns.device_wait_idle)(rt_dev);
            (self.fns.destroy_sem)(rt_dev, sem, null());
            (self.fns.destroy_pool)(rt_dev, pool, null());
            destroy_as(rt_dev, tlas_handle, null());
            destroy_as(rt_dev, blas_handle, null());
            for (b, m) in [
                (scratch_buf, scratch_mem),
                (tlas_buf, tlas_mem),
                (inst_buf, inst_mem),
                (blas_buf, blas_mem),
                (vb, vb_mem),
            ] {
                (self.fns.destroy_buffer)(rt_dev, b, null());
                (self.fns.free_mem)(rt_dev, m, null());
            }
            (self.fns.destroy_device)(rt_dev, null());
        }

        Ok(HardwareBvhBench {
            backend: BackendKind::Vulkan,
            triangle_count: tri_count,
            instance_count: inst_count,
            blas_bytes: blas_sizes.acceleration_structure_size,
            tlas_bytes: tlas_sizes.acceleration_structure_size,
            scratch_bytes,
            bvh_build_ms,
            bvh_update_ms,
        })
    }
}
