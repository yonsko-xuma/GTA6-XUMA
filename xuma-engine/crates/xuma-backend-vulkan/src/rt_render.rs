//! XUMA Vulkan Hardware Ray Tracing Visual Renderer (`xuma-backend-vulkan/src/rt_render.rs`).
//!
//! Executes REAL GPU Vulkan Ray Tracing (`VK_KHR_acceleration_structure` + `VK_KHR_ray_query`)
//! on RTX 4060 Ti RT Cores using our pure-Rust SPIR-V 1.4 `SPV_KHR_ray_query` compute shader:
//! - Hardware BLAS build (`vkCmdBuildAccelerationStructuresKHR`)
//! - Hardware TLAS build (`ALLOW_UPDATE | PREFER_FAST_TRACE`)
//! - Hardware TLAS refit (`VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR`)
//! - Hardware `VK_KHR_ray_query` Compute Dispatch for RT Primary Hits, Soft RT Shadows,
//!   RT Reflections, and G-Buffer (normal + depth) for the XUMA À-Trous Denoiser.

use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};
use std::time::Instant;

use xuma_hal::{BackendKind, Camera, HalError, MemoryTier};
use xuma_rt::{DenoiseParams, GBufferPixel, GpuRtTri, RtParams, RtSceneGeometry, RtVisualOutput};

use crate::spirv_rt::{emit_rt_denoise_spv, emit_rt_trace_spv};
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
    VkBuffer, VkBufferCopy, VkBufferCreateInfo, VkCommandBuffer, VkCommandBufferAllocateInfo,
    VkCommandBufferBeginInfo, VkCommandPool, VkCommandPoolCreateInfo, VkDevice, VkDeviceCreateInfo,
    VkDeviceMemory, VkDeviceQueueCreateInfo, VkDeviceSize, VkMemoryAllocateInfo,
    VkMemoryRequirements, VkPhysicalDeviceTimelineSemaphoreFeatures, VkQueue, VkResult,
    VkSemaphore, VkSemaphoreCreateInfo, VkSemaphoreTypeCreateInfo, VkSemaphoreWaitInfo,
    VkSubmitInfo, VkTimelineSemaphoreSubmitInfo, VulkanDevice, load_dev_fn, load_inst_fn,
};

type VkAccelerationStructureKHR = u64;
type VkDeviceAddress = u64;
type VkShaderModule = u64;
type VkDescriptorSetLayout = u64;
type VkPipelineLayout = u64;
type VkPipeline = u64;
type VkDescriptorPool = u64;
type VkDescriptorSet = u64;

const ST_MEM_ALLOC_FLAGS: u32 = 1000060000;
const ST_BDA_INFO: u32 = 1000244001;
const ST_BDA_FEAT: u32 = 1000257000;
const ST_AS_FEAT: u32 = 1000150013;
const ST_RQ_FEAT: u32 = 1000348013;
const ST_AS_BUILD_GEOM: u32 = 1000150000;
const ST_AS_CREATE: u32 = 1000150017;
const ST_AS_TRIS: u32 = 1000150005;
const ST_AS_INSTS: u32 = 1000150004;
const ST_AS_GEOM: u32 = 1000150006;
const ST_AS_SIZES: u32 = 1000150020;
const ST_AS_ADDR: u32 = 1000244002;
const ST_WRITE_DS_AS: u32 = 1000150007;
const ST_SHADER_MOD_CI: u32 = 16;
const ST_PIPE_STAGE_CI: u32 = 18;
const ST_COMP_PIPE_CI: u32 = 29;
const ST_PIPE_LAY_CI: u32 = 30;
const ST_DSL_CI: u32 = 32;
const ST_DPOOL_CI: u32 = 33;
const ST_DS_ALLOC: u32 = 34;
const ST_WRITE_DS: u32 = 35;
const ST_MEM_BARRIER: u32 = 46;

const USAGE_UBO: u32 = 0x10;
const USAGE_SSBO: u32 = 0x20;
const USAGE_BDA: u32 = 0x0002_0000;
const USAGE_AS_INPUT: u32 = 0x0008_0000;
const USAGE_AS_STORE: u32 = 0x0010_0000;

const DT_UBO: u32 = 6;
const DT_SSBO: u32 = 7;
const DT_AS: u32 = 1000150000;

#[repr(C)]
struct VkBdaFeat { s_type: u32, p_next: *mut c_void, bda: u32, cr: u32, md: u32 }
#[repr(C)]
struct VkAsFeat { s_type: u32, p_next: *mut c_void, acc: u32, cr: u32, ind: u32, host: u32, uab: u32 }
#[repr(C)]
struct VkRqFeat { s_type: u32, p_next: *mut c_void, ray_query: u32 }
#[repr(C)]
struct VkMemFlags { s_type: u32, p_next: *const c_void, flags: u32, mask: u32 }
#[repr(C)]
struct VkBdaInfo { s_type: u32, p_next: *const c_void, buf: VkBuffer }

#[repr(C)]
#[derive(Clone, Copy)]
struct VkAsTris {
    s_type: u32, p_next: *const c_void, fmt: u32, vdata: VkDeviceAddress, vstride: VkDeviceSize,
    max_v: u32, itype: u32, idata: VkDeviceAddress, tdata: VkDeviceAddress,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct VkAsInsts { s_type: u32, p_next: *const c_void, arr_ptrs: u32, data: VkDeviceAddress }
#[repr(C)]
#[derive(Clone, Copy)]
union VkAsGeomData { tris: VkAsTris, insts: VkAsInsts }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkAsGeom { s_type: u32, p_next: *const c_void, gtype: u32, data: VkAsGeomData, flags: u32 }
#[repr(C)]
struct VkAsBuildGeom {
    s_type: u32, p_next: *const c_void, atype: u32, flags: u32, mode: u32,
    src: VkAccelerationStructureKHR, dst: VkAccelerationStructureKHR,
    gcount: u32, pgeoms: *const VkAsGeom, ppgeoms: *const *const VkAsGeom, scratch: VkDeviceAddress,
}
#[repr(C)]
struct VkAsBuildRange { prim_c: u32, prim_off: u32, first_v: u32, xform_off: u32 }
#[repr(C)]
struct VkAsSizes { s_type: u32, p_next: *mut c_void, as_size: VkDeviceSize, upd_scratch: VkDeviceSize, bld_scratch: VkDeviceSize }
#[repr(C)]
struct VkAsCreate { s_type: u32, p_next: *const c_void, flags: u32, buf: VkBuffer, off: VkDeviceSize, size: VkDeviceSize, atype: u32, dev_addr: VkDeviceAddress }
#[repr(C)]
struct VkAsAddrInfo { s_type: u32, p_next: *const c_void, acc: VkAccelerationStructureKHR }
#[repr(C)]
struct VkAsInst { xform: [f32; 12], id_mask: u32, sbt_flags: u32, as_ref: u64 }
#[repr(C)]
struct VkMemBarrier { s_type: u32, p_next: *const c_void, sa: u32, da: u32 }

#[repr(C)]
struct VkShaderModCI { s_type: u32, p_next: *const c_void, flags: u32, code_size: usize, p_code: *const u32 }
#[repr(C)]
struct VkDslBind { binding: u32, dtype: u32, count: u32, stages: u32, imm: *const c_void }
#[repr(C)]
struct VkDslCI { s_type: u32, p_next: *const c_void, flags: u32, count: u32, binds: *const VkDslBind }
#[repr(C)]
struct VkPipeLayCI { s_type: u32, p_next: *const c_void, flags: u32, sl_c: u32, sls: *const VkDescriptorSetLayout, pc_c: u32, pcs: *const c_void }
#[repr(C)]
struct VkPipeStageCI { s_type: u32, p_next: *const c_void, flags: u32, stage: u32, module: VkShaderModule, name: *const c_char, spec: *const c_void }
#[repr(C)]
struct VkCompPipeCI { s_type: u32, p_next: *const c_void, flags: u32, stage: VkPipeStageCI, layout: VkPipelineLayout, base: VkPipeline, base_idx: i32 }
#[repr(C)]
struct VkDPoolSize { dtype: u32, count: u32 }
#[repr(C)]
struct VkDPoolCI { s_type: u32, p_next: *const c_void, flags: u32, max_sets: u32, sc: u32, sizes: *const VkDPoolSize }
#[repr(C)]
struct VkDSAlloc { s_type: u32, p_next: *const c_void, pool: VkDescriptorPool, count: u32, layouts: *const VkDescriptorSetLayout }
#[repr(C)]
struct VkDescBufInfo { buf: VkBuffer, off: VkDeviceSize, range: VkDeviceSize }
#[repr(C)]
struct VkWriteDsAs { s_type: u32, p_next: *const c_void, count: u32, accs: *const VkAccelerationStructureKHR }
#[repr(C)]
struct VkWriteDS {
    s_type: u32, p_next: *const c_void, dst_set: VkDescriptorSet, dst_bind: u32, dst_elem: u32,
    count: u32, dtype: u32, img: *const c_void, buf: *const VkDescBufInfo, texel: *const c_void,
}

impl VulkanDevice {
    /// Executes real hardware Vulkan Ray Tracing (`VK_KHR_acceleration_structure` + `VK_KHR_ray_query`)
    /// on RTX RT Cores: BLAS build + TLAS build + TLAS refit + RT shadows & reflections dispatch.
    pub fn render_vulkan_rt_scene(
        &self,
        scene: &RtSceneGeometry,
        cam: &Camera,
        light_dir: [f32; 3],
        width: u32,
        height: u32,
        spp: u32,
        shadow_softness: f32,
        frame_seed: u32,
    ) -> Result<RtVisualOutput, HalError> {
        let gipa = self.get_inst_proc;
        let gdpa = self.get_dev_proc;
        let inst = self.instance;
        let phys = self.phys;

        let create_dev: unsafe extern "system" fn(*mut c_void, *const VkDeviceCreateInfo, *const c_void, *mut VkDevice) -> VkResult =
            unsafe { load_inst_fn(gipa, inst, c"vkCreateDevice") }?;

        // Enable RT + RayQuery + BDA + SPIR-V 1.4 extensions
        let mut rq_feat = VkRqFeat { s_type: ST_RQ_FEAT, p_next: null_mut(), ray_query: 1 };
        let mut as_feat = VkAsFeat {
            s_type: ST_AS_FEAT, p_next: (&raw mut rq_feat).cast(),
            acc: 1, cr: 0, ind: 0, host: 0, uab: 0,
        };
        let mut bda_feat = VkBdaFeat {
            s_type: ST_BDA_FEAT, p_next: (&raw mut as_feat).cast(),
            bda: 1, cr: 0, md: 0,
        };
        let mut tl_feat = VkPhysicalDeviceTimelineSemaphoreFeatures {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
            p_next: (&raw mut bda_feat).cast(),
            timeline_semaphore: 1,
        };

        let prio = 1.0f32;
        let qci = VkDeviceQueueCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_next: null(), flags: 0,
            queue_family_index: self.gfx_family,
            queue_count: 1, p_queue_priorities: &prio,
        };
        let exts = [
            c"VK_KHR_acceleration_structure".as_ptr(),
            c"VK_KHR_ray_query".as_ptr(),
            c"VK_KHR_deferred_host_operations".as_ptr(),
            c"VK_KHR_buffer_device_address".as_ptr(),
            c"VK_KHR_spirv_1_4".as_ptr(),
            c"VK_KHR_shader_float_controls".as_ptr(),
        ];
        let mut dev: VkDevice = null_mut();
        let rc = unsafe {
            create_dev(phys, &VkDeviceCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
                p_next: (&raw mut tl_feat).cast(), flags: 0,
                queue_create_info_count: 1, p_queue_create_infos: &qci,
                enabled_layer_count: 0, pp_enabled_layer_names: null(),
                enabled_extension_count: exts.len() as u32, pp_enabled_extension_names: exts.as_ptr(),
                p_enabled_features: null(),
            }, null(), &mut dev)
        };
        if rc != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateDevice(VK_KHR_ray_query) failed: {rc}")));
        }

        // Load device functions
        let destroy_dev: unsafe extern "system" fn(VkDevice, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyDevice") }?;
        let get_q: unsafe extern "system" fn(VkDevice, u32, u32, *mut VkQueue) = unsafe { load_dev_fn(gdpa, dev, c"vkGetDeviceQueue") }?;
        let create_buf: unsafe extern "system" fn(VkDevice, *const VkBufferCreateInfo, *const c_void, *mut VkBuffer) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateBuffer") }?;
        let destroy_buf: unsafe extern "system" fn(VkDevice, VkBuffer, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyBuffer") }?;
        let get_reqs: unsafe extern "system" fn(VkDevice, VkBuffer, *mut VkMemoryRequirements) = unsafe { load_dev_fn(gdpa, dev, c"vkGetBufferMemoryRequirements") }?;
        let alloc_mem: unsafe extern "system" fn(VkDevice, *const VkMemoryAllocateInfo, *const c_void, *mut VkDeviceMemory) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkAllocateMemory") }?;
        let free_mem: unsafe extern "system" fn(VkDevice, VkDeviceMemory, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkFreeMemory") }?;
        let bind_mem: unsafe extern "system" fn(VkDevice, VkBuffer, VkDeviceMemory, VkDeviceSize) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkBindBufferMemory") }?;
        let map_mem: unsafe extern "system" fn(VkDevice, VkDeviceMemory, VkDeviceSize, VkDeviceSize, u32, *mut *mut c_void) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkMapMemory") }?;
        let unmap_mem: unsafe extern "system" fn(VkDevice, VkDeviceMemory) = unsafe { load_dev_fn(gdpa, dev, c"vkUnmapMemory") }?;
        let get_bda: unsafe extern "system" fn(VkDevice, *const VkBdaInfo) -> VkDeviceAddress = unsafe { load_dev_fn(gdpa, dev, c"vkGetBufferDeviceAddressKHR") }?;
        let get_as_sizes: unsafe extern "system" fn(VkDevice, u32, *const VkAsBuildGeom, *const u32, *mut VkAsSizes) = unsafe { load_dev_fn(gdpa, dev, c"vkGetAccelerationStructureBuildSizesKHR") }?;
        let create_as: unsafe extern "system" fn(VkDevice, *const VkAsCreate, *const c_void, *mut VkAccelerationStructureKHR) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateAccelerationStructureKHR") }?;
        let destroy_as: unsafe extern "system" fn(VkDevice, VkAccelerationStructureKHR, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyAccelerationStructureKHR") }?;
        let get_as_addr: unsafe extern "system" fn(VkDevice, *const VkAsAddrInfo) -> VkDeviceAddress = unsafe { load_dev_fn(gdpa, dev, c"vkGetAccelerationStructureDeviceAddressKHR") }?;
        let cmd_build_as: unsafe extern "system" fn(VkCommandBuffer, u32, *const VkAsBuildGeom, *const *const VkAsBuildRange) = unsafe { load_dev_fn(gdpa, dev, c"vkCmdBuildAccelerationStructuresKHR") }?;
        let create_sh: unsafe extern "system" fn(VkDevice, *const VkShaderModCI, *const c_void, *mut VkShaderModule) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateShaderModule") }?;
        let destroy_sh: unsafe extern "system" fn(VkDevice, VkShaderModule, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyShaderModule") }?;
        let create_dsl: unsafe extern "system" fn(VkDevice, *const VkDslCI, *const c_void, *mut VkDescriptorSetLayout) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateDescriptorSetLayout") }?;
        let destroy_dsl: unsafe extern "system" fn(VkDevice, VkDescriptorSetLayout, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyDescriptorSetLayout") }?;
        let create_pl: unsafe extern "system" fn(VkDevice, *const VkPipeLayCI, *const c_void, *mut VkPipelineLayout) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreatePipelineLayout") }?;
        let destroy_pl: unsafe extern "system" fn(VkDevice, VkPipelineLayout, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyPipelineLayout") }?;
        let create_cp: unsafe extern "system" fn(VkDevice, u64, u32, *const VkCompPipeCI, *const c_void, *mut VkPipeline) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateComputePipelines") }?;
        let destroy_pipe: unsafe extern "system" fn(VkDevice, VkPipeline, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyPipeline") }?;
        let create_dp: unsafe extern "system" fn(VkDevice, *const VkDPoolCI, *const c_void, *mut VkDescriptorPool) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateDescriptorPool") }?;
        let destroy_dp: unsafe extern "system" fn(VkDevice, VkDescriptorPool, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyDescriptorPool") }?;
        let alloc_ds: unsafe extern "system" fn(VkDevice, *const VkDSAlloc, *mut VkDescriptorSet) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkAllocateDescriptorSets") }?;
        let upd_ds: unsafe extern "system" fn(VkDevice, u32, *const VkWriteDS, u32, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkUpdateDescriptorSets") }?;
        let create_pool: unsafe extern "system" fn(VkDevice, *const VkCommandPoolCreateInfo, *const c_void, *mut VkCommandPool) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateCommandPool") }?;
        let destroy_pool: unsafe extern "system" fn(VkDevice, VkCommandPool, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroyCommandPool") }?;
        let alloc_cmd: unsafe extern "system" fn(VkDevice, *const VkCommandBufferAllocateInfo, *mut VkCommandBuffer) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkAllocateCommandBuffers") }?;
        let begin_cmd: unsafe extern "system" fn(VkCommandBuffer, *const VkCommandBufferBeginInfo) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkBeginCommandBuffer") }?;
        let end_cmd: unsafe extern "system" fn(VkCommandBuffer) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkEndCommandBuffer") }?;
        let reset_cmd: unsafe extern "system" fn(VkCommandBuffer, u32) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkResetCommandBuffer") }?;
        let cmd_barrier: unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32, u32, *const VkMemBarrier, u32, *const c_void, u32, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkCmdPipelineBarrier") }?;
        let cmd_bind_pipe: unsafe extern "system" fn(VkCommandBuffer, u32, VkPipeline) = unsafe { load_dev_fn(gdpa, dev, c"vkCmdBindPipeline") }?;
        let cmd_bind_ds: unsafe extern "system" fn(VkCommandBuffer, u32, VkPipelineLayout, u32, u32, *const VkDescriptorSet, u32, *const u32) = unsafe { load_dev_fn(gdpa, dev, c"vkCmdBindDescriptorSets") }?;
        let cmd_dispatch: unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32) = unsafe { load_dev_fn(gdpa, dev, c"vkCmdDispatch") }?;
        let cmd_copy_buf: unsafe extern "system" fn(VkCommandBuffer, VkBuffer, VkBuffer, u32, *const VkBufferCopy) = unsafe { load_dev_fn(gdpa, dev, c"vkCmdCopyBuffer") }?;
        let create_sem: unsafe extern "system" fn(VkDevice, *const VkSemaphoreCreateInfo, *const c_void, *mut VkSemaphore) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkCreateSemaphore") }?;
        let destroy_sem: unsafe extern "system" fn(VkDevice, VkSemaphore, *const c_void) = unsafe { load_dev_fn(gdpa, dev, c"vkDestroySemaphore") }?;
        let wait_sem: unsafe extern "system" fn(VkDevice, *const VkSemaphoreWaitInfo, u64) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkWaitSemaphores") }?;
        let q_submit: unsafe extern "system" fn(VkQueue, u32, *const VkSubmitInfo, u64) -> VkResult = unsafe { load_dev_fn(gdpa, dev, c"vkQueueSubmit") }?;

        let mut queue: VkQueue = null_mut();
        unsafe { get_q(dev, self.gfx_family, 0, &mut queue) };

        let mk_buf = |size: u64, usage: u32, props: u32, bda: bool| -> Result<(VkBuffer, VkDeviceMemory, u64), HalError> {
            let mut b: VkBuffer = 0;
            let r = unsafe {
                create_buf(dev, &VkBufferCreateInfo {
                    s_type: 12, p_next: null(), flags: 0, size: size.max(256), usage,
                    sharing_mode: VK_SHARING_MODE_EXCLUSIVE, queue_family_index_count: 0, p_queue_family_indices: null(),
                }, null(), &mut b)
            };
            if r != VK_SUCCESS {
                return Err(HalError::Backend(format!("vkCreateBuffer: {r}")));
            }
            let mut reqs = VkMemoryRequirements { size: 0, alignment: 0, memory_type_bits: 0, _pad: 0 };
            unsafe { get_reqs(dev, b, &mut reqs) };
            let mti = self.find_memory_type(reqs.memory_type_bits, props, 0).ok_or(HalError::OutOfMemory { requested: size, tier: MemoryTier::LocalVram })?;
            let mflags = VkMemFlags { s_type: ST_MEM_ALLOC_FLAGS, p_next: null(), flags: 0x2, mask: 0 };
            let mut m: VkDeviceMemory = 0;
            let r = unsafe {
                alloc_mem(dev, &VkMemoryAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                    p_next: if bda { (&raw const mflags).cast() } else { null() },
                    allocation_size: reqs.size, memory_type_index: mti,
                }, null(), &mut m)
            };
            if r != VK_SUCCESS {
                unsafe { destroy_buf(dev, b, null()) };
                return Err(HalError::Backend(format!("vkAllocateMemory: {r}")));
            }
            unsafe { bind_mem(dev, b, m, 0) };
            let addr = if bda { unsafe { get_bda(dev, &VkBdaInfo { s_type: ST_BDA_INFO, p_next: null(), buf: b }) } } else { 0 };
            Ok((b, m, addr))
        };

        let host_props = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        let dev_props = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;

        let upload = |bytes: &[u8], usage: u32, bda: bool| -> Result<(VkBuffer, VkDeviceMemory, u64), HalError> {
            let (b, m, a) = mk_buf(bytes.len() as u64, usage, host_props, bda)?;
            let mut p = null_mut();
            unsafe {
                map_mem(dev, m, 0, bytes.len() as u64, 0, &mut p);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>(), bytes.len());
                unmap_mem(dev, m);
            }
            Ok((b, m, a))
        };

        // Upload VB (for BLAS), triangles SSBO, and RtParams UBO
        let vb_bytes = unsafe { std::slice::from_raw_parts(scene.blas_vertices.as_ptr().cast::<u8>(), scene.blas_vertices.len() * size_of::<[f32; 3]>()) };
        let (vb, vb_m, vb_addr) = upload(vb_bytes, USAGE_AS_INPUT | USAGE_BDA, true)?;

        let tri_bytes = unsafe { std::slice::from_raw_parts(scene.triangles.as_ptr().cast::<u8>(), scene.triangles.len() * size_of::<GpuRtTri>()) };
        let (tri_b, tri_m, _) = upload(tri_bytes, USAGE_SSBO, false)?;

        let params = RtParams::from_camera(cam, light_dir, width, height, spp, shadow_softness, frame_seed, scene.triangles.len() as u32);
        let ubo_bytes = unsafe { std::slice::from_raw_parts((&raw const params).cast::<u8>(), size_of::<RtParams>()) };
        let (ubo_b, ubo_m, _) = upload(ubo_bytes, USAGE_UBO, false)?;

        // Output DEVICE_LOCAL VRAM SSBOs (full GPU bandwidth!) + ping-pong denoiser + host readbacks
        let pixel_count = (width as u64) * (height as u64);
        let out_bytes = pixel_count * 16;
        let (rad_b, rad_m, _) = mk_buf(out_bytes, USAGE_SSBO | 0x1, dev_props, false)?;
        let (gb_b, gb_m, _) = mk_buf(out_bytes, USAGE_SSBO | 0x1, dev_props, false)?;
        let (dtmp_b, dtmp_m, _) = mk_buf(out_bytes, USAGE_SSBO, dev_props, false)?;
        let (dout_b, dout_m, _) = mk_buf(out_bytes, USAGE_SSBO | 0x1, dev_props, false)?;
        let (rb_rad_b, rb_rad_m, _) = mk_buf(out_bytes, 0x2, host_props, false)?;
        let (rb_den_b, rb_den_m, _) = mk_buf(out_bytes, 0x2, host_props, false)?;
        let (rb_gb_b, rb_gb_m, _) = mk_buf(out_bytes, 0x2, host_props, false)?;

        let d_p0 = DenoiseParams {
            width, height, step_size: 1,
            sigma_color_sq: 0.14 * 0.14, sigma_normal: 64.0, sigma_depth: 0.25,
            _pad0: 0.0, _pad1: 0.0, _pad_tail: [0; 56],
        };
        let d_p1 = DenoiseParams { step_size: 2, ..d_p0 };
        let (dubo0_b, dubo0_m, _) = upload(unsafe { std::slice::from_raw_parts((&raw const d_p0).cast::<u8>(), size_of::<DenoiseParams>()) }, USAGE_UBO, false)?;
        let (dubo1_b, dubo1_m, _) = upload(unsafe { std::slice::from_raw_parts((&raw const d_p1).cast::<u8>(), size_of::<DenoiseParams>()) }, USAGE_UBO, false)?;

        // 1. BLAS build info & creation
        let tri_count = scene.triangles.len() as u32;
        let blas_geom = VkAsGeom {
            s_type: ST_AS_GEOM, p_next: null(), gtype: 0, // TRIANGLES
            data: VkAsGeomData {
                tris: VkAsTris {
                    s_type: ST_AS_TRIS, p_next: null(), fmt: 106, // R32G32B32_SFLOAT
                    vdata: vb_addr, vstride: size_of::<[f32; 3]>() as u64,
                    max_v: scene.blas_vertices.len().saturating_sub(1) as u32,
                    itype: 1000165000, // NONE_KHR
                    idata: 0, tdata: 0,
                },
            },
            flags: 1, // OPAQUE
        };
        let mut blas_binfo = VkAsBuildGeom {
            s_type: ST_AS_BUILD_GEOM, p_next: null(), atype: 1, flags: 4, mode: 0, // BLAS, PREFER_FAST_TRACE, BUILD
            src: 0, dst: 0, gcount: 1, pgeoms: &blas_geom, ppgeoms: null(), scratch: 0,
        };
        let mut blas_sz = VkAsSizes { s_type: ST_AS_SIZES, p_next: null_mut(), as_size: 0, upd_scratch: 0, bld_scratch: 0 };
        unsafe { get_as_sizes(dev, 1, &blas_binfo, &tri_count, &mut blas_sz) };
        let (blas_b, blas_m, _) = mk_buf(blas_sz.as_size, USAGE_AS_STORE | USAGE_BDA, dev_props, true)?;
        let mut blas: VkAccelerationStructureKHR = 0;
        unsafe {
            create_as(dev, &VkAsCreate {
                s_type: ST_AS_CREATE, p_next: null(), flags: 0, buf: blas_b, off: 0, size: blas_sz.as_size, atype: 1, dev_addr: 0,
            }, null(), &mut blas);
        }
        let blas_addr = unsafe { get_as_addr(dev, &VkAsAddrInfo { s_type: ST_AS_ADDR, p_next: null(), acc: blas }) };

        // 2. TLAS instance & creation
        let inst_data = VkAsInst {
            xform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            id_mask: 0xFF << 24,
            sbt_flags: 0,
            as_ref: blas_addr,
        };
        let inst_bytes = unsafe { std::slice::from_raw_parts((&raw const inst_data).cast::<u8>(), size_of::<VkAsInst>()) };
        let (inst_b, inst_m, inst_addr) = upload(inst_bytes, USAGE_AS_INPUT | USAGE_BDA, true)?;
        let tlas_geom = VkAsGeom {
            s_type: ST_AS_GEOM, p_next: null(), gtype: 2, // INSTANCES
            data: VkAsGeomData { insts: VkAsInsts { s_type: ST_AS_INSTS, p_next: null(), arr_ptrs: 0, data: inst_addr } },
            flags: 1,
        };
        let mut tlas_binfo = VkAsBuildGeom {
            s_type: ST_AS_BUILD_GEOM, p_next: null(), atype: 0, flags: 5, mode: 0, // TLAS, ALLOW_UPDATE | PREFER_FAST_TRACE, BUILD
            src: 0, dst: 0, gcount: 1, pgeoms: &tlas_geom, ppgeoms: null(), scratch: 0,
        };
        let one = 1u32;
        let mut tlas_sz = VkAsSizes { s_type: ST_AS_SIZES, p_next: null_mut(), as_size: 0, upd_scratch: 0, bld_scratch: 0 };
        unsafe { get_as_sizes(dev, 1, &tlas_binfo, &one, &mut tlas_sz) };
        let (tlas_b, tlas_m, _) = mk_buf(tlas_sz.as_size, USAGE_AS_STORE | USAGE_BDA, dev_props, true)?;
        let mut tlas: VkAccelerationStructureKHR = 0;
        unsafe {
            create_as(dev, &VkAsCreate {
                s_type: ST_AS_CREATE, p_next: null(), flags: 0, buf: tlas_b, off: 0, size: tlas_sz.as_size, atype: 0, dev_addr: 0,
            }, null(), &mut tlas);
        }

        let scratch_sz = blas_sz.bld_scratch.max(tlas_sz.bld_scratch).max(tlas_sz.upd_scratch).max(256);
        let (scr_b, scr_m, scr_addr) = mk_buf(scratch_sz, USAGE_SSBO | USAGE_BDA, dev_props, true)?;

        // 3. SPIR-V 1.4 SPV_KHR_ray_query compute pipeline + descriptors
        let spv = emit_rt_trace_spv();
        let mut sh: VkShaderModule = 0;
        let rc = unsafe {
            create_sh(dev, &VkShaderModCI {
                s_type: ST_SHADER_MOD_CI, p_next: null(), flags: 0,
                code_size: spv.len() * 4, p_code: spv.as_ptr(),
            }, null(), &mut sh)
        };
        if rc != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateShaderModule(RT SPIR-V 1.4): {rc}")));
        }

        let binds = [
            VkDslBind { binding: 0, dtype: DT_UBO, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 1, dtype: DT_AS, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 2, dtype: DT_SSBO, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 3, dtype: DT_SSBO, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 4, dtype: DT_SSBO, count: 1, stages: 0x20, imm: null() },
        ];
        let mut dsl: VkDescriptorSetLayout = 0;
        unsafe { create_dsl(dev, &VkDslCI { s_type: ST_DSL_CI, p_next: null(), flags: 0, count: 5, binds: binds.as_ptr() }, null(), &mut dsl) };
        let mut pl: VkPipelineLayout = 0;
        unsafe { create_pl(dev, &VkPipeLayCI { s_type: ST_PIPE_LAY_CI, p_next: null(), flags: 0, sl_c: 1, sls: &dsl, pc_c: 0, pcs: null() }, null(), &mut pl) };
        let mut pipe: VkPipeline = 0;
        let rc = unsafe {
            create_cp(dev, 0, 1, &VkCompPipeCI {
                s_type: ST_COMP_PIPE_CI, p_next: null(), flags: 0,
                stage: VkPipeStageCI { s_type: ST_PIPE_STAGE_CI, p_next: null(), flags: 0, stage: 0x20, module: sh, name: c"main".as_ptr(), spec: null() },
                layout: pl, base: 0, base_idx: -1,
            }, null(), &mut pipe)
        };
        unsafe { destroy_sh(dev, sh, null()) };
        if rc != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateComputePipelines(RT): {rc}")));
        }

        // 3b. SPIR-V 1.4 GPU Compute À-Trous Denoiser pipeline + descriptor sets
        let den_spv = emit_rt_denoise_spv();
        let mut den_sh: VkShaderModule = 0;
        let rc = unsafe {
            create_sh(dev, &VkShaderModCI {
                s_type: ST_SHADER_MOD_CI, p_next: null(), flags: 0,
                code_size: den_spv.len() * 4, p_code: den_spv.as_ptr(),
            }, null(), &mut den_sh)
        };
        if rc != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateShaderModule(Denoise SPIR-V): {rc}")));
        }
        let den_binds = [
            VkDslBind { binding: 0, dtype: DT_UBO, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 1, dtype: DT_SSBO, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 2, dtype: DT_SSBO, count: 1, stages: 0x20, imm: null() },
            VkDslBind { binding: 3, dtype: DT_SSBO, count: 1, stages: 0x20, imm: null() },
        ];
        let mut den_dsl: VkDescriptorSetLayout = 0;
        unsafe { create_dsl(dev, &VkDslCI { s_type: ST_DSL_CI, p_next: null(), flags: 0, count: 4, binds: den_binds.as_ptr() }, null(), &mut den_dsl) };
        let mut den_pl: VkPipelineLayout = 0;
        unsafe { create_pl(dev, &VkPipeLayCI { s_type: ST_PIPE_LAY_CI, p_next: null(), flags: 0, sl_c: 1, sls: &den_dsl, pc_c: 0, pcs: null() }, null(), &mut den_pl) };
        let mut den_pipe: VkPipeline = 0;
        let rc = unsafe {
            create_cp(dev, 0, 1, &VkCompPipeCI {
                s_type: ST_COMP_PIPE_CI, p_next: null(), flags: 0,
                stage: VkPipeStageCI { s_type: ST_PIPE_STAGE_CI, p_next: null(), flags: 0, stage: 0x20, module: den_sh, name: c"main".as_ptr(), spec: null() },
                layout: den_pl, base: 0, base_idx: -1,
            }, null(), &mut den_pipe)
        };
        unsafe { destroy_sh(dev, den_sh, null()) };
        if rc != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateComputePipelines(Denoise): {rc}")));
        }

        let psizes = [
            VkDPoolSize { dtype: DT_UBO, count: 3 },
            VkDPoolSize { dtype: DT_AS, count: 1 },
            VkDPoolSize { dtype: DT_SSBO, count: 9 },
        ];
        let mut dpool: VkDescriptorPool = 0;
        unsafe { create_dp(dev, &VkDPoolCI { s_type: ST_DPOOL_CI, p_next: null(), flags: 0, max_sets: 3, sc: 3, sizes: psizes.as_ptr() }, null(), &mut dpool) };
        let mut dset: VkDescriptorSet = 0;
        let mut den_ds0: VkDescriptorSet = 0;
        let mut den_ds1: VkDescriptorSet = 0;
        unsafe {
            alloc_ds(dev, &VkDSAlloc { s_type: ST_DS_ALLOC, p_next: null(), pool: dpool, count: 1, layouts: &dsl }, &mut dset);
            alloc_ds(dev, &VkDSAlloc { s_type: ST_DS_ALLOC, p_next: null(), pool: dpool, count: 1, layouts: &den_dsl }, &mut den_ds0);
            alloc_ds(dev, &VkDSAlloc { s_type: ST_DS_ALLOC, p_next: null(), pool: dpool, count: 1, layouts: &den_dsl }, &mut den_ds1);
        }

        let bi_ubo = VkDescBufInfo { buf: ubo_b, off: 0, range: size_of::<RtParams>() as u64 };
        let w_as = VkWriteDsAs { s_type: ST_WRITE_DS_AS, p_next: null(), count: 1, accs: &tlas };
        let bi_tri = VkDescBufInfo { buf: tri_b, off: 0, range: tri_bytes.len() as u64 };
        let bi_rad = VkDescBufInfo { buf: rad_b, off: 0, range: out_bytes };
        let bi_gb = VkDescBufInfo { buf: gb_b, off: 0, range: out_bytes };
        let bi_dtmp = VkDescBufInfo { buf: dtmp_b, off: 0, range: out_bytes };
        let bi_dout = VkDescBufInfo { buf: dout_b, off: 0, range: out_bytes };
        let bi_du0 = VkDescBufInfo { buf: dubo0_b, off: 0, range: size_of::<DenoiseParams>() as u64 };
        let bi_du1 = VkDescBufInfo { buf: dubo1_b, off: 0, range: size_of::<DenoiseParams>() as u64 };
        let writes = [
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: dset, dst_bind: 0, dst_elem: 0, count: 1, dtype: DT_UBO, img: null(), buf: &bi_ubo, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: (&raw const w_as).cast(), dst_set: dset, dst_bind: 1, dst_elem: 0, count: 1, dtype: DT_AS, img: null(), buf: null(), texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: dset, dst_bind: 2, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_tri, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: dset, dst_bind: 3, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_rad, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: dset, dst_bind: 4, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_gb, texel: null() },
            // Denoise pass 0: rad -> dtmp
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds0, dst_bind: 0, dst_elem: 0, count: 1, dtype: DT_UBO, img: null(), buf: &bi_du0, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds0, dst_bind: 1, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_rad, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds0, dst_bind: 2, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_gb, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds0, dst_bind: 3, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_dtmp, texel: null() },
            // Denoise pass 1: dtmp -> dout
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds1, dst_bind: 0, dst_elem: 0, count: 1, dtype: DT_UBO, img: null(), buf: &bi_du1, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds1, dst_bind: 1, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_dtmp, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds1, dst_bind: 2, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_gb, texel: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), dst_set: den_ds1, dst_bind: 3, dst_elem: 0, count: 1, dtype: DT_SSBO, img: null(), buf: &bi_dout, texel: null() },
        ];
        unsafe { upd_ds(dev, writes.len() as u32, writes.as_ptr(), 0, null()) };

        // 4. Command pool, buffer & timeline semaphore
        let mut cpool: VkCommandPool = 0;
        unsafe {
            create_pool(dev, &VkCommandPoolCreateInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, p_next: null(),
                flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, queue_family_index: self.gfx_family,
            }, null(), &mut cpool);
        }
        let mut cmd: VkCommandBuffer = null_mut();
        unsafe {
            alloc_cmd(dev, &VkCommandBufferAllocateInfo {
                s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, p_next: null(),
                command_pool: cpool, level: VK_COMMAND_BUFFER_LEVEL_PRIMARY, command_buffer_count: 1,
            }, &mut cmd);
        }
        let sem_ty = VkSemaphoreTypeCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO, p_next: null(),
            semaphore_type: VK_SEMAPHORE_TYPE_TIMELINE, initial_value: 0,
        };
        let mut sem: VkSemaphore = 0;
        unsafe {
            create_sem(dev, &VkSemaphoreCreateInfo {
                s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, p_next: (&raw const sem_ty).cast(), flags: 0,
            }, null(), &mut sem);
        }

        let mut tl_val = 0u64;
        let mut run_cmd = |record: &dyn Fn(VkCommandBuffer)| -> Result<f64, HalError> {
            tl_val += 1;
            unsafe {
                reset_cmd(cmd, 0);
                begin_cmd(cmd, &VkCommandBufferBeginInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, p_next: null(),
                    flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, p_inheritance_info: null(),
                });
                record(cmd);
                end_cmd(cmd);
            }
            let t0 = Instant::now();
            let ts = VkTimelineSemaphoreSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, p_next: null(),
                wait_semaphore_value_count: 0, p_wait_semaphore_values: null(),
                signal_semaphore_value_count: 1, p_signal_semaphore_values: &tl_val,
            };
            let si = VkSubmitInfo {
                s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO, p_next: (&raw const ts).cast(),
                wait_semaphore_count: 0, p_wait_semaphores: null(), p_wait_dst_stage_mask: null(),
                command_buffer_count: 1, p_command_buffers: &cmd,
                signal_semaphore_count: 1, p_signal_semaphores: &sem,
            };
            unsafe {
                q_submit(queue, 1, &si, 0);
                wait_sem(dev, &VkSemaphoreWaitInfo {
                    s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, p_next: null(), flags: 0,
                    semaphore_count: 1, p_semaphores: &sem, p_values: &tl_val,
                }, 10_000_000_000);
            }
            Ok(t0.elapsed().as_secs_f64() * 1000.0)
        };

        // Pass A: Build BLAS
        blas_binfo.dst = blas;
        blas_binfo.scratch = scr_addr;
        let blas_range = VkAsBuildRange { prim_c: tri_count, prim_off: 0, first_v: 0, xform_off: 0 };
        let blas_rptr: *const VkAsBuildRange = &blas_range;
        let blas_build_ms = run_cmd(&|c| unsafe {
            cmd_build_as(c, 1, &blas_binfo, &blas_rptr);
            let mb = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x0040_0000, da: 0x0020_0000 };
            cmd_barrier(c, 0x0200_0000, 0x0200_0000, 0, 1, &mb, 0, null(), 0, null());
        })?;

        // Pass B: Build TLAS
        tlas_binfo.dst = tlas;
        tlas_binfo.scratch = scr_addr;
        let tlas_range = VkAsBuildRange { prim_c: 1, prim_off: 0, first_v: 0, xform_off: 0 };
        let tlas_rptr: *const VkAsBuildRange = &tlas_range;
        let tlas_build_ms = run_cmd(&|c| unsafe {
            cmd_build_as(c, 1, &tlas_binfo, &tlas_rptr);
            let mb = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x0040_0000, da: 0x0020_0000 };
            cmd_barrier(c, 0x0200_0000, 0x0000_0800, 0, 1, &mb, 0, null(), 0, null());
        })?;

        // Pass C: Refit TLAS (UPDATE)
        let tlas_upd = VkAsBuildGeom {
            s_type: ST_AS_BUILD_GEOM, p_next: null(), atype: 0, flags: 5, mode: 1,
            src: tlas, dst: tlas, gcount: 1, pgeoms: &tlas_geom, ppgeoms: null(), scratch: scr_addr,
        };
        let tlas_refit_ms = run_cmd(&|c| unsafe {
            cmd_build_as(c, 1, &tlas_upd, &tlas_rptr);
            let mb = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x0040_0000, da: 0x0020_0000 };
            cmd_barrier(c, 0x0200_0000, 0x0000_0800, 0, 1, &mb, 0, null(), 0, null());
        })?;

        // Pass D: Dispatch Hardware VK_KHR_ray_query Compute Shader (writing to DEVICE_LOCAL VRAM!)
        let rt_dispatch_ms = run_cmd(&|c| unsafe {
            cmd_bind_pipe(c, 1, pipe); // COMPUTE = 1
            cmd_bind_ds(c, 1, pl, 0, 1, &dset, 0, null());
            cmd_dispatch(c, width.div_ceil(8), height.div_ceil(8), 1);
            let mb = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x40, da: 0x20 }; // SHADER_WRITE -> SHADER_READ
            cmd_barrier(c, 0x0800, 0x0800, 0, 1, &mb, 0, null(), 0, null());
        })?;

        // Pass D2: GPU Compute À-Trous Denoiser (2 ping-pong passes in < 1 ms!)
        let gpu_denoise_ms = run_cmd(&|c| unsafe {
            cmd_bind_pipe(c, 1, den_pipe);
            cmd_bind_ds(c, 1, den_pl, 0, 1, &den_ds0, 0, null());
            cmd_dispatch(c, width.div_ceil(8), height.div_ceil(8), 1);
            let mb1 = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x40, da: 0x20 };
            cmd_barrier(c, 0x0800, 0x0800, 0, 1, &mb1, 0, null(), 0, null());
            cmd_bind_ds(c, 1, den_pl, 0, 1, &den_ds1, 0, null());
            cmd_dispatch(c, width.div_ceil(8), height.div_ceil(8), 1);
            let mb2 = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x40, da: 0x800 }; // SHADER_WRITE -> TRANSFER_READ
            cmd_barrier(c, 0x0800, 0x1000, 0, 1, &mb2, 0, null(), 0, null());
        })?;

        // Pass E: Copy DEVICE_LOCAL outputs -> host readbacks
        let _ = run_cmd(&|c| unsafe {
            let reg = VkBufferCopy { src_offset: 0, dst_offset: 0, size: out_bytes };
            cmd_copy_buf(c, rad_b, rb_rad_b, 1, &reg);
            cmd_copy_buf(c, dout_b, rb_den_b, 1, &reg);
            cmd_copy_buf(c, gb_b, rb_gb_b, 1, &reg);
            let mb = VkMemBarrier { s_type: ST_MEM_BARRIER, p_next: null(), sa: 0x1000, da: 0x2000 };
            cmd_barrier(c, 0x1000, 0x4000, 0, 1, &mb, 0, null(), 0, null());
        })?;

        // Readback raw radiance, GPU-denoised radiance & G-Buffer
        let mut radiance = vec![[0.0f32; 3]; pixel_count as usize];
        let mut denoised_radiance = vec![[0.0f32; 3]; pixel_count as usize];
        let mut gbuf = vec![GBufferPixel { normal: [0.0; 3], depth: 100.0 }; pixel_count as usize];
        unsafe {
            let mut p = null_mut();
            map_mem(dev, rb_rad_m, 0, out_bytes, 0, &mut p);
            let raw = std::slice::from_raw_parts(p.cast::<[f32; 4]>(), pixel_count as usize);
            for (d, s) in radiance.iter_mut().zip(raw.iter()) {
                *d = [s[0], s[1], s[2]];
            }
            unmap_mem(dev, rb_rad_m);

            map_mem(dev, rb_den_m, 0, out_bytes, 0, &mut p);
            let raw_d = std::slice::from_raw_parts(p.cast::<[f32; 4]>(), pixel_count as usize);
            for (d, s) in denoised_radiance.iter_mut().zip(raw_d.iter()) {
                *d = [s[0], s[1], s[2]];
            }
            unmap_mem(dev, rb_den_m);

            map_mem(dev, rb_gb_m, 0, out_bytes, 0, &mut p);
            let raw_g = std::slice::from_raw_parts(p.cast::<[f32; 4]>(), pixel_count as usize);
            for (d, s) in gbuf.iter_mut().zip(raw_g.iter()) {
                *d = GBufferPixel { normal: [s[0], s[1], s[2]], depth: s[3] };
            }
            unmap_mem(dev, rb_gb_m);
        }

        // Clean reverse-order teardown
        unsafe {
            destroy_sem(dev, sem, null());
            destroy_pool(dev, cpool, null());
            destroy_dp(dev, dpool, null());
            destroy_pipe(dev, den_pipe, null());
            destroy_pl(dev, den_pl, null());
            destroy_dsl(dev, den_dsl, null());
            destroy_pipe(dev, pipe, null());
            destroy_pl(dev, pl, null());
            destroy_dsl(dev, dsl, null());
            destroy_as(dev, tlas, null());
            destroy_as(dev, blas, null());
            for (b, m) in [
                (scr_b, scr_m), (tlas_b, tlas_m), (inst_b, inst_m), (blas_b, blas_m),
                (rb_gb_b, rb_gb_m), (rb_den_b, rb_den_m), (rb_rad_b, rb_rad_m),
                (dubo1_b, dubo1_m), (dubo0_b, dubo0_m),
                (dout_b, dout_m), (dtmp_b, dtmp_m),
                (gb_b, gb_m), (rad_b, rad_m), (ubo_b, ubo_m), (tri_b, tri_m), (vb, vb_m),
            ] {
                destroy_buf(dev, b, null());
                free_mem(dev, m, null());
            }
            destroy_dev(dev, null());
        }

        Ok(RtVisualOutput {
            backend: BackendKind::Vulkan,
            gpu_name: self.device_name.clone(),
            width,
            height,
            spp,
            triangle_count: tri_count,
            blas_bytes: blas_sz.as_size,
            tlas_bytes: tlas_sz.as_size,
            scratch_bytes: scratch_sz,
            blas_build_ms,
            tlas_build_ms,
            tlas_refit_ms,
            rt_dispatch_ms,
            gpu_denoise_ms,
            radiance,
            denoised_radiance,
            gbuf,
        })
    }
}
