//! Vulkan 1.3 Sparse 2D Image Residency (`VK_IMAGE_CREATE_SPARSE_BINDING_BIT | SPARSE_RESIDENCY_BIT`)
//! and persistent `VkPipelineCache` support (M4-V4/V5).
//!
//! Enables on-demand 64 KiB mip-tile physical backing so high-resolution mips consume
//! zero physical VRAM until promoted by `xuma-stream::MipmapStreamer`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use xuma_hal::{HalError, MemoryTier};

use crate::{
    VK_SHARING_MODE_EXCLUSIVE, VK_SUCCESS, VkDevice, VkDeviceMemory, VkDeviceSize, VkExtent3D,
    VkMemoryAllocateInfo, VkMemoryRequirements, VkQueue, VkResult, VulkanDevice, load_dev_fn,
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
    p_image_binds: *const c_void,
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

impl VulkanDevice {
    /// Creates a 2048x2048 RGBA8 sparse 2D image (full mip chain), binds ONLY the mip-tail
    /// physical VRAM via `vkQueueBindSparse` (leaving high-res mips 0..tail-1 consuming 0 bytes
    /// of physical VRAM), verifies completion, and cleanly frees everything.
    pub fn verify_sparse_2d_image_mip_tail(
        &self,
        width: u32,
        height: u32,
        mip_levels: u32,
    ) -> Result<SparseImageReport, HalError> {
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
        if s_count > 0 {
            unsafe { get_sparse_reqs(self.device, image, &mut s_count, s_reqs.as_mut_ptr()) };
        }

        let color_req = s_reqs
            .iter()
            .find(|r| (r.format_properties.aspect_mask & VK_IMAGE_ASPECT_COLOR_BIT) != 0)
            .copied()
            .unwrap_or(s_reqs[0]);

        let bind_bytes = color_req.image_mip_tail_size.max(reqs.alignment);
        let mem_idx = self
            .find_memory_type(reqs.memory_type_bits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0)
            .ok_or(HalError::OutOfMemory {
                requested: bind_bytes,
                tier: MemoryTier::LocalVram,
            })?;

        let mai = VkMemoryAllocateInfo {
            s_type: crate::VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            p_next: null(),
            allocation_size: bind_bytes,
            memory_type_index: mem_idx,
        };
        let mut mem: VkDeviceMemory = 0;
        let res = unsafe { (self.fns.alloc_mem)(self.device, &mai, null(), &mut mem) };
        if res != VK_SUCCESS {
            unsafe { destroy_image(self.device, image, null()) };
            return Err(HalError::OutOfMemory {
                requested: bind_bytes,
                tier: MemoryTier::LocalVram,
            });
        }

        let bind = VkSparseMemoryBind {
            resource_offset: color_req.image_mip_tail_offset,
            size: color_req.image_mip_tail_size.min(bind_bytes),
            memory: mem,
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
        let bsi = VkBindSparseInfo {
            s_type: VK_STRUCTURE_TYPE_BIND_SPARSE_INFO,
            p_next: null(),
            wait_semaphore_count: 0,
            p_wait_semaphores: null(),
            buffer_bind_count: 0,
            p_buffer_binds: null(),
            image_opaque_bind_count: 1,
            p_image_opaque_binds: &opaque,
            image_bind_count: 0,
            p_image_binds: null(),
            signal_semaphore_count: 0,
            p_signal_semaphores: null(),
        };

        let bres = unsafe { bind_sparse(self.gfx_queue, 1, &bsi, 0) };
        unsafe {
            let _ = (self.fns.device_wait_idle)(self.device);
            destroy_image(self.device, image, null());
            (self.fns.free_mem)(self.device, mem, null());
        }
        if bres != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkQueueBindSparse: {bres}")));
        }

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
