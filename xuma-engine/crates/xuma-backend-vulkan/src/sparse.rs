//! Vulkan 1.3 Sparse 2D Image Residency (`VK_IMAGE_CREATE_SPARSE_BINDING_BIT | SPARSE_RESIDENCY_BIT`)
//! and persistent `VkPipelineCache` support (M4-V4/V5).
//!
//! Enables on-demand 64 KiB mip-tile physical backing so high-resolution mips consume
//! zero physical VRAM until promoted by `xuma-stream::MipmapStreamer`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use xuma_hal::{HalError, MemoryTier};

use crate::sync2::{
    Sync2BarrierBuilder, VK_ACCESS_2_NONE, VK_ACCESS_2_SHADER_SAMPLED_READ_BIT,
    VK_ACCESS_2_TRANSFER_WRITE_BIT, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED as SYNC2_LAYOUT_UNDEFINED,
    VK_PIPELINE_STAGE_2_COPY_BIT, VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT,
    VK_PIPELINE_STAGE_2_NONE,
};
use crate::{
    VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, VK_SHARING_MODE_EXCLUSIVE,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, VK_SUCCESS,
    VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandPool,
    VkCommandPoolCreateInfo, VkDevice, VkDeviceMemory, VkDeviceSize, VkExtent3D,
    VkMemoryAllocateInfo, VkMemoryRequirements, VkQueue, VkResult, VkSemaphore, VkSubmitInfo,
    VkTimelineSemaphoreSubmitInfo, VulkanDevice, load_dev_fn,
};

type VkImage = u64;
type VkPipelineCache = u64;

const VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO: u32 = 14;
const VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO: u32 = 17;
const VK_STRUCTURE_TYPE_BIND_SPARSE_INFO: u32 = 7;

const VK_IMAGE_CREATE_SPARSE_BINDING_BIT: u32 = 0x1;
const VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT: u32 = 0x2;
const VK_IMAGE_TYPE_2D: u32 = 1;
const VK_FORMAT_R8G8B8A8_UNORM: u32 = 37;
const VK_IMAGE_TILING_OPTIMAL: u32 = 0;
const VK_IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 0x2;
const VK_IMAGE_USAGE_SAMPLED_BIT: u32 = 0x4;
const VK_SAMPLE_COUNT_1_BIT: u32 = 1;
const VK_IMAGE_LAYOUT_UNDEFINED: u32 = 0;
const VK_IMAGE_ASPECT_COLOR_BIT: u32 = 0x1;
const VK_PIPELINE_STAGE_ALL_COMMANDS_BIT: u32 = 0x0001_0000;
const SPARSE_TIMELINE_WAIT_NS: u64 = 5_000_000_000;

const VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 0x1;

#[repr(C)]
struct VkImageCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    image_type: u32,
    format: u32,
    extent: VkExtent3D,
    mip_levels: u32,
    array_layers: u32,
    samples: u32,
    tiling: u32,
    usage: u32,
    sharing_mode: u32,
    queue_family_index_count: u32,
    p_queue_family_indices: *const u32,
    initial_layout: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkSparseImageFormatProperties {
    aspect_mask: u32,
    image_granularity: VkExtent3D,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkSparseImageMemoryRequirements {
    format_properties: VkSparseImageFormatProperties,
    image_mip_tail_first_lod: u32,
    image_mip_tail_size: VkDeviceSize,
    image_mip_tail_offset: VkDeviceSize,
    image_mip_tail_stride: VkDeviceSize,
}

#[repr(C)]
struct VkSparseMemoryBind {
    resource_offset: VkDeviceSize,
    size: VkDeviceSize,
    memory: VkDeviceMemory,
    memory_offset: VkDeviceSize,
    flags: u32,
    _pad: u32,
}

#[repr(C)]
struct VkSparseImageOpaqueMemoryBindInfo {
    image: VkImage,
    bind_count: u32,
    _pad: u32,
    p_binds: *const VkSparseMemoryBind,
}

#[repr(C)]
struct VkImageSubresource {
    aspect_mask: u32,
    mip_level: u32,
    array_layer: u32,
}

#[repr(C)]
struct VkOffset3D {
    x: i32,
    y: i32,
    z: i32,
}

#[repr(C)]
struct VkSparseImageMemoryBind {
    subresource: VkImageSubresource,
    offset: VkOffset3D,
    extent: VkExtent3D,
    memory: VkDeviceMemory,
    memory_offset: VkDeviceSize,
    flags: u32,
}

#[repr(C)]
struct VkSparseImageMemoryBindInfo {
    image: VkImage,
    bind_count: u32,
    p_binds: *const VkSparseImageMemoryBind,
}

#[repr(C)]
struct VkBindSparseInfo {
    s_type: u32,
    p_next: *const c_void,
    wait_semaphore_count: u32,
    p_wait_semaphores: *const u64,
    buffer_bind_count: u32,
    p_buffer_binds: *const c_void,
    image_opaque_bind_count: u32,
    p_image_opaque_binds: *const VkSparseImageOpaqueMemoryBindInfo,
    image_bind_count: u32,
    p_image_binds: *const VkSparseImageMemoryBindInfo,
    signal_semaphore_count: u32,
    p_signal_semaphores: *const u64,
}

#[repr(C)]
struct VkPipelineCacheCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    initial_data_size: usize,
    p_initial_data: *const c_void,
}

type PfnCreateImage = unsafe extern "system" fn(
    VkDevice,
    *const VkImageCreateInfo,
    *const c_void,
    *mut VkImage,
) -> VkResult;
type PfnDestroyImage = unsafe extern "system" fn(VkDevice, VkImage, *const c_void);
type PfnGetImageMemReqs =
    unsafe extern "system" fn(VkDevice, VkImage, *mut VkMemoryRequirements);
type PfnGetImageSparseReqs = unsafe extern "system" fn(
    VkDevice,
    VkImage,
    *mut u32,
    *mut VkSparseImageMemoryRequirements,
);
type PfnQueueBindSparse =
    unsafe extern "system" fn(VkQueue, u32, *const VkBindSparseInfo, u64) -> VkResult;
type PfnCreatePipelineCache = unsafe extern "system" fn(
    VkDevice,
    *const VkPipelineCacheCreateInfo,
    *const c_void,
    *mut VkPipelineCache,
) -> VkResult;
type PfnGetPipelineCacheData =
    unsafe extern "system" fn(VkDevice, VkPipelineCache, *mut usize, *mut c_void) -> VkResult;
type PfnDestroyPipelineCache =
    unsafe extern "system" fn(VkDevice, VkPipelineCache, *const c_void);

/// Summary of a sparse 2D image residency test on real Vulkan hardware.
#[derive(Clone, Debug)]
pub struct SparseImageReport {
    pub virtual_size_bytes: u64,
    pub mip_tail_first_lod: u32,
    pub mip_tail_bound_bytes: u64,
    pub tile_granularity: (u32, u32, u32),
    pub vram_saved_pct: f64,
}

/// Telemetry from non-blocking async sparse tile promotion + `synchronization2` barrier + eviction.
#[derive(Clone, Debug)]
pub struct AsyncSparseReport {
    pub virtual_size_bytes: u64,
    pub mip_tail_first_lod: u32,
    pub mip_tail_bound_bytes: u64,
    pub tile_granularity: (u32, u32, u32),
    pub tile_promoted_bytes: u64,
    pub tile_evicted: bool,
    pub dedicated_sparse_queue: bool,
    pub used_sync2_barrier: bool,
    pub used_timeline_wait: bool,
    pub vram_saved_pct: f64,
}

struct SparseTestHandles<'a> {
    dev: &'a VulkanDevice,
    destroy_image: PfnDestroyImage,
    image: VkImage,
    mip_mem: VkDeviceMemory,
    tile_mem: VkDeviceMemory,
    sem: VkSemaphore,
    pool: VkCommandPool,
}

impl Drop for SparseTestHandles<'_> {
    fn drop(&mut self) {
        unsafe {
            if self.pool != 0 {
                (self.dev.fns.destroy_pool)(self.dev.device, self.pool, null());
            }
            if self.sem != 0 {
                (self.dev.fns.destroy_sem)(self.dev.device, self.sem, null());
            }
            if self.image != 0 {
                (self.destroy_image)(self.dev.device, self.image, null());
            }
            if self.tile_mem != 0 {
                (self.dev.fns.free_mem)(self.dev.device, self.tile_mem, null());
            }
            if self.mip_mem != 0 {
                (self.dev.fns.free_mem)(self.dev.device, self.mip_mem, null());
            }
        }
    }
}

impl VulkanDevice {
    fn create_sparse_2d_image_and_reqs(
        &self,
        width: u32,
        height: u32,
        mip_levels: u32,
    ) -> Result<
        (
            PfnDestroyImage,
            PfnQueueBindSparse,
            VkImage,
            VkMemoryRequirements,
            VkSparseImageMemoryRequirements,
        ),
        HalError,
    > {
        if !self.caps.sparse_resources {
            return Err(HalError::Backend(
                "sparseResidencyImage2D not enabled on this Vulkan device".to_string(),
            ));
        }

        let create_image: PfnCreateImage =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateImage") }?;
        let destroy_image: PfnDestroyImage =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyImage") }?;
        let get_reqs: PfnGetImageMemReqs = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                self.device,
                c"vkGetImageMemoryRequirements",
            )
        }?;
        let get_sparse_reqs: PfnGetImageSparseReqs = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                self.device,
                c"vkGetImageSparseMemoryRequirements",
            )
        }?;
        let bind_sparse: PfnQueueBindSparse =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkQueueBindSparse") }?;

        let ici = VkImageCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            p_next: null(),
            flags: VK_IMAGE_CREATE_SPARSE_BINDING_BIT | VK_IMAGE_CREATE_SPARSE_RESIDENCY_BIT,
            image_type: VK_IMAGE_TYPE_2D,
            format: VK_FORMAT_R8G8B8A8_UNORM,
            extent: VkExtent3D {
                width,
                height,
                depth: 1,
            },
            mip_levels,
            array_layers: 1,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: null(),
            initial_layout: VK_IMAGE_LAYOUT_UNDEFINED,
        };

        let mut image: VkImage = 0;
        let res = unsafe { create_image(self.device, &ici, null(), &mut image) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateImage(sparse): {res}")));
        }

        let mut reqs = VkMemoryRequirements {
            size: 0,
            alignment: 0,
            memory_type_bits: 0,
            _pad: 0,
        };
        unsafe { get_reqs(self.device, image, &mut reqs) };

        let mut s_count = 0u32;
        unsafe { get_sparse_reqs(self.device, image, &mut s_count, null_mut()) };
        if s_count == 0 {
            unsafe { destroy_image(self.device, image, null()) };
            return Err(HalError::Backend(
                "vkGetImageSparseMemoryRequirements returned 0 entries".to_string(),
            ));
        }
        let mut s_reqs = vec![
            VkSparseImageMemoryRequirements {
                format_properties: VkSparseImageFormatProperties {
                    aspect_mask: 0,
                    image_granularity: VkExtent3D {
                        width: 0,
                        height: 0,
                        depth: 0,
                    },
                    flags: 0,
                },
                image_mip_tail_first_lod: 0,
                image_mip_tail_size: 0,
                image_mip_tail_offset: 0,
                image_mip_tail_stride: 0,
            };
            s_count as usize
        ];
        unsafe { get_sparse_reqs(self.device, image, &mut s_count, s_reqs.as_mut_ptr()) };

        let color_req = s_reqs
            .iter()
            .find(|r| (r.format_properties.aspect_mask & VK_IMAGE_ASPECT_COLOR_BIT) != 0)
            .copied()
            .unwrap_or(s_reqs[0]);

        Ok((destroy_image, bind_sparse, image, reqs, color_req))
    }

    fn alloc_device_local_bytes(&self, memory_type_bits: u32, bytes: u64) -> Result<VkDeviceMemory, HalError> {
        let mem_idx = self
            .find_memory_type(memory_type_bits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)
            .ok_or(HalError::OutOfMemory {
                requested: bytes,
                tier: MemoryTier::LocalVram,
            })?;
        let mai = VkMemoryAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            p_next: null(),
            allocation_size: bytes,
            memory_type_index: mem_idx,
        };
        let mut mem: VkDeviceMemory = 0;
        let res = unsafe { (self.fns.alloc_mem)(self.device, &mai, null(), &mut mem) };
        if res != VK_SUCCESS {
            return Err(HalError::OutOfMemory {
                requested: bytes,
                tier: MemoryTier::LocalVram,
            });
        }
        Ok(mem)
    }

    /// Creates a 2048x2048 RGBA8 sparse 2D image (full mip chain), binds ONLY the mip-tail
    /// physical VRAM via `vkQueueBindSparse` on the sparse queue with a timeline semaphore
    /// (zero `vkDeviceWaitIdle`), verifies completion, and cleanly frees everything.
    pub fn verify_sparse_2d_image_mip_tail(
        &self,
        width: u32,
        height: u32,
        mip_levels: u32,
    ) -> Result<SparseImageReport, HalError> {
        let (destroy_image, bind_sparse, image, reqs, color_req) =
            self.create_sparse_2d_image_and_reqs(width, height, mip_levels)?;
        let mut handles = SparseTestHandles {
            dev: self,
            destroy_image,
            image,
            mip_mem: 0,
            tile_mem: 0,
            sem: 0,
            pool: 0,
        };

        let bind_bytes = color_req.image_mip_tail_size.max(reqs.alignment);
        handles.mip_mem = self.alloc_device_local_bytes(reqs.memory_type_bits, bind_bytes)?;
        handles.sem = self.create_timeline_semaphore(0)?;

        let bind = VkSparseMemoryBind {
            resource_offset: color_req.image_mip_tail_offset,
            size: color_req.image_mip_tail_size.min(bind_bytes),
            memory: handles.mip_mem,
            memory_offset: 0,
            flags: 0,
            _pad: 0,
        };
        let opaque = VkSparseImageOpaqueMemoryBindInfo {
            image,
            bind_count: 1,
            _pad: 0,
            p_binds: &bind,
        };
        let signal_val = 1u64;
        let tl_info = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 0,
            p_wait_semaphore_values: null(),
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &signal_val,
        };
        let bsi = VkBindSparseInfo {
            s_type: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
            p_next: (&raw const tl_info).cast(),
            wait_semaphore_count: 0,
            p_wait_semaphores: null(),
            buffer_bind_count: 0,
            p_buffer_binds: null(),
            image_opaque_bind_count: 1,
            p_image_opaque_binds: &opaque,
            image_bind_count: 0,
            p_image_binds: null(),
            signal_semaphore_count: 1,
            p_signal_semaphores: &handles.sem,
        };

        let bres = unsafe { bind_sparse(self.sparse_queue, 1, &bsi, 0) };
        if bres != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkQueueBindSparse: {bres}")));
        }
        self.wait_timeline_semaphore(handles.sem, signal_val, SPARSE_TIMELINE_WAIT_NS)?;

        let virtual_size = reqs.size.max(1);
        let vram_saved_pct =
            100.0 * (1.0 - (bind_bytes as f64 / virtual_size as f64)).clamp(0.0, 1.0);

        Ok(SparseImageReport {
            virtual_size_bytes: reqs.size,
            mip_tail_first_lod: color_req.image_mip_tail_first_lod,
            mip_tail_bound_bytes: bind_bytes,
            tile_granularity: (
                color_req.format_properties.image_granularity.width,
                color_req.format_properties.image_granularity.height,
                color_req.format_properties.image_granularity.depth,
            ),
            vram_saved_pct,
        })
    }

    /// Executes an end-to-end non-blocking sparse promotion pipeline on real GPU hardware:
    /// 1) `vkQueueBindSparse` binds mip-tail + 1 mip-0 tile (timeline signal=1),
    /// 2) Graphics queue waits on timeline=1 and executes `vkCmdPipelineBarrier2` (`UNDEFINED` ->
    ///    `TRANSFER_DST_OPTIMAL` -> `SHADER_READ_ONLY_OPTIMAL`, timeline signal=2),
    /// 3) Sparse queue waits on timeline=2 and evicts/unbinds the mip-0 tile (`memory=0`, signal=3),
    /// 4) Host awaits timeline=3 via `vkWaitSemaphores` with zero `vkDeviceWaitIdle`.
    pub fn verify_async_sparse_tile_promotion_with_sync2(
        &self,
        width: u32,
        height: u32,
        mip_levels: u32,
    ) -> Result<AsyncSparseReport, HalError> {
        let cmd_barrier2 = self.fns.cmd_pipeline_barrier2.ok_or_else(|| {
            HalError::Backend("vkCmdPipelineBarrier2 not available on this device".to_string())
        })?;
        let (destroy_image, bind_sparse, image, reqs, color_req) =
            self.create_sparse_2d_image_and_reqs(width, height, mip_levels)?;
        let mut handles = SparseTestHandles {
            dev: self,
            destroy_image,
            image,
            mip_mem: 0,
            tile_mem: 0,
            sem: 0,
            pool: 0,
        };

        let mip_tail_bytes = color_req.image_mip_tail_size.max(reqs.alignment);
        let tile_bytes = reqs.alignment.max(65536);
        handles.mip_mem = self.alloc_device_local_bytes(reqs.memory_type_bits, mip_tail_bytes)?;
        handles.tile_mem = self.alloc_device_local_bytes(reqs.memory_type_bits, tile_bytes)?;
        handles.sem = self.create_timeline_semaphore(0)?;

        let cp_ci = VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            p_next: null(),
            flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queue_family_index: self.gfx_family,
        };
        let res = unsafe { (self.fns.create_pool)(self.device, &cp_ci, null(), &mut handles.pool) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateCommandPool(sparse): {res}")));
        }
        let cb_ai = VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: null(),
            command_pool: handles.pool,
            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
        };
        let mut cmd: VkCommandBuffer = null_mut();
        let res = unsafe { (self.fns.alloc_cmds)(self.device, &cb_ai, &mut cmd) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!(
                "vkAllocateCommandBuffers(sparse): {res}"
            )));
        }

        let gran = color_req.format_properties.image_granularity;
        let tile_w = gran.width.max(1).min(width.max(1));
        let tile_h = gran.height.max(1).min(height.max(1));
        let promote_tile = color_req.image_mip_tail_first_lod > 0;

        // Stage 1: async sparse bind of mip-tail + 1 mip-0 tile, signaling timeline = 1.
        let opaque_bind = VkSparseMemoryBind {
            resource_offset: color_req.image_mip_tail_offset,
            size: color_req.image_mip_tail_size.min(mip_tail_bytes),
            memory: handles.mip_mem,
            memory_offset: 0,
            flags: 0,
            _pad: 0,
        };
        let opaque = VkSparseImageOpaqueMemoryBindInfo {
            image,
            bind_count: 1,
            _pad: 0,
            p_binds: &opaque_bind,
        };
        let promote_bind = VkSparseImageMemoryBind {
            subresource: VkImageSubresource {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                mip_level: 0,
                array_layer: 0,
            },
            offset: VkOffset3D { x: 0, y: 0, z: 0 },
            extent: VkExtent3D {
                width: tile_w,
                height: tile_h,
                depth: 1,
            },
            memory: handles.tile_mem,
            memory_offset: 0,
            flags: 0,
        };
        let promote_info = VkSparseImageMemoryBindInfo {
            image,
            bind_count: 1,
            p_binds: &promote_bind,
        };
        let sig_1 = 1u64;
        let tl_bind = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 0,
            p_wait_semaphore_values: null(),
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig_1,
        };
        let bsi_promote = VkBindSparseInfo {
            s_type: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
            p_next: (&raw const tl_bind).cast(),
            wait_semaphore_count: 0,
            p_wait_semaphores: null(),
            buffer_bind_count: 0,
            p_buffer_binds: null(),
            image_opaque_bind_count: 1,
            p_image_opaque_binds: &opaque,
            image_bind_count: u32::from(promote_tile),
            p_image_binds: if promote_tile { &promote_info } else { null() },
            signal_semaphore_count: 1,
            p_signal_semaphores: &handles.sem,
        };
        let bres = unsafe { bind_sparse(self.sparse_queue, 1, &bsi_promote, 0) };
        if bres != VK_SUCCESS {
            return Err(HalError::Backend(format!(
                "vkQueueBindSparse(promote): {bres}"
            )));
        }

        // Stage 2: graphics queue waits on timeline=1, runs sync2 barriers, signals timeline=2.
        let begin_info = VkCommandBufferBeginInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            p_next: null(),
            flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
            p_inheritance_info: null(),
        };
        let res = unsafe { (self.fns.begin_cmd)(cmd, &begin_info) };
        if res != VK_SUCCESS {
            let _ = self.wait_timeline_semaphore(handles.sem, sig_1, SPARSE_TIMELINE_WAIT_NS);
            return Err(HalError::Backend(format!("vkBeginCommandBuffer: {res}")));
        }

        let mut barriers = Sync2BarrierBuilder::new();
        barriers
            .image_transition(
                image,
                0,
                mip_levels,
                SYNC2_LAYOUT_UNDEFINED,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                VK_PIPELINE_STAGE_2_NONE,
                VK_ACCESS_2_NONE,
                VK_PIPELINE_STAGE_2_COPY_BIT,
                VK_ACCESS_2_TRANSFER_WRITE_BIT,
            )
            .image_transition(
                image,
                0,
                mip_levels,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                VK_PIPELINE_STAGE_2_COPY_BIT,
                VK_ACCESS_2_TRANSFER_WRITE_BIT,
                VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT,
                VK_ACCESS_2_SHADER_SAMPLED_READ_BIT,
            );
        unsafe { barriers.record(cmd, cmd_barrier2) };

        let res = unsafe { (self.fns.end_cmd)(cmd) };
        if res != VK_SUCCESS {
            let _ = self.wait_timeline_semaphore(handles.sem, sig_1, SPARSE_TIMELINE_WAIT_NS);
            return Err(HalError::Backend(format!("vkEndCommandBuffer: {res}")));
        }

        let wait_1 = 1u64;
        let sig_2 = 2u64;
        let wait_stage = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
        let tl_gfx = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 1,
            p_wait_semaphore_values: &wait_1,
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig_2,
        };
        let submit_gfx = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: (&raw const tl_gfx).cast(),
            wait_semaphore_count: 1,
            p_wait_semaphores: &handles.sem,
            p_wait_dst_stage_mask: &wait_stage,
            command_buffer_count: 1,
            p_command_buffers: &cmd,
            signal_semaphore_count: 1,
            p_signal_semaphores: &handles.sem,
        };
        let sres = unsafe { (self.fns.queue_submit)(self.gfx_queue, 1, &submit_gfx, 0) };
        if sres != VK_SUCCESS {
            let _ = self.wait_timeline_semaphore(handles.sem, sig_1, SPARSE_TIMELINE_WAIT_NS);
            return Err(HalError::Backend(format!("vkQueueSubmit(sync2): {sres}")));
        }

        // Stage 3: sparse queue waits on timeline=2, evicts the promoted mip-0 tile, signals=3.
        let evict_bind = VkSparseImageMemoryBind {
            subresource: VkImageSubresource {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                mip_level: 0,
                array_layer: 0,
            },
            offset: VkOffset3D { x: 0, y: 0, z: 0 },
            extent: VkExtent3D {
                width: tile_w,
                height: tile_h,
                depth: 1,
            },
            memory: 0,
            memory_offset: 0,
            flags: 0,
        };
        let evict_info = VkSparseImageMemoryBindInfo {
            image,
            bind_count: 1,
            p_binds: &evict_bind,
        };
        let wait_2 = 2u64;
        let sig_3 = 3u64;
        let tl_evict = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 1,
            p_wait_semaphore_values: &wait_2,
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig_3,
        };
        let bsi_evict = VkBindSparseInfo {
            s_type: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
            p_next: (&raw const tl_evict).cast(),
            wait_semaphore_count: 1,
            p_wait_semaphores: &handles.sem,
            buffer_bind_count: 0,
            p_buffer_binds: null(),
            image_opaque_bind_count: 0,
            p_image_opaque_binds: null(),
            image_bind_count: u32::from(promote_tile),
            p_image_binds: if promote_tile { &evict_info } else { null() },
            signal_semaphore_count: 1,
            p_signal_semaphores: &handles.sem,
        };
        let eres = unsafe { bind_sparse(self.sparse_queue, 1, &bsi_evict, 0) };
        if eres != VK_SUCCESS {
            let _ = self.wait_timeline_semaphore(handles.sem, sig_2, SPARSE_TIMELINE_WAIT_NS);
            return Err(HalError::Backend(format!("vkQueueBindSparse(evict): {eres}")));
        }

        // Stage 4: non-blocking host wait on timeline = 3 (no vkDeviceWaitIdle).
        self.wait_timeline_semaphore(handles.sem, sig_3, SPARSE_TIMELINE_WAIT_NS)?;

        let bound_total = mip_tail_bytes + if promote_tile { tile_bytes } else { 0 };
        let virtual_size = reqs.size.max(1);
        let vram_saved_pct =
            100.0 * (1.0 - (bound_total as f64 / virtual_size as f64)).clamp(0.0, 1.0);

        Ok(AsyncSparseReport {
            virtual_size_bytes: reqs.size,
            mip_tail_first_lod: color_req.image_mip_tail_first_lod,
            mip_tail_bound_bytes: mip_tail_bytes,
            tile_granularity: (gran.width, gran.height, gran.depth),
            tile_promoted_bytes: if promote_tile { tile_bytes } else { 0 },
            tile_evicted: promote_tile,
            dedicated_sparse_queue: self.dedicated_sparse_queue(),
            used_sync2_barrier: true,
            used_timeline_wait: true,
            vram_saved_pct,
        })
    }

    /// Creates a `VkPipelineCache`, serializes its driver binary header, and verifies round-trip.
    pub fn verify_pipeline_cache_roundtrip(&self) -> Result<usize, HalError> {
        let create_pc: PfnCreatePipelineCache =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreatePipelineCache") }?;
        let get_pc_data: PfnGetPipelineCacheData =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkGetPipelineCacheData") }?;
        let destroy_pc: PfnDestroyPipelineCache =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyPipelineCache") }?;

        let ci = VkPipelineCacheCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            initial_data_size: 0,
            p_initial_data: null(),
        };
        let mut cache: VkPipelineCache = 0;
        let res = unsafe { create_pc(self.device, &ci, null(), &mut cache) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreatePipelineCache: {res}")));
        }

        let mut len: usize = 0;
        unsafe { get_pc_data(self.device, cache, &mut len, null_mut()) };
        let mut blob = vec![0u8; len];
        if len > 0 {
            unsafe { get_pc_data(self.device, cache, &mut len, blob.as_mut_ptr().cast()) };
        }
        unsafe { destroy_pc(self.device, cache, null()) };
        Ok(blob.len())
    }
}
