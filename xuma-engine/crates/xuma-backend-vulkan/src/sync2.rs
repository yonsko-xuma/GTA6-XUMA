//! Vulkan 1.3 `synchronization2` (`vkCmdPipelineBarrier2`) ABI types and barrier builder.
//!
//! Pure `#[repr(C)]` definitions matching Win64 Vulkan 1.3 structures without external SDK crates,
//! replacing legacy coarse `VkPipelineStageFlags` barriers with fine-grained 64-bit stage/access
//! scopes (`COPY_BIT`, `TRANSFER_WRITE_BIT`, `FRAGMENT_SHADER_BIT`, `SHADER_SAMPLED_READ_BIT`, etc.).

use std::ffi::c_void;
use std::ptr::null;

use crate::{VkBool32, VkCommandBuffer};

pub const VK_STRUCTURE_TYPE_MEMORY_BARRIER_2: u32 = 1000314000;
pub const VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2: u32 = 1000314001;
pub const VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2: u32 = 1000314002;
pub const VK_STRUCTURE_TYPE_DEPENDENCY_INFO: u32 = 1000314003;
pub const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SYNCHRONIZATION_2_FEATURES: u32 = 1000314007;

pub const VK_QUEUE_FAMILY_IGNORED: u32 = 0xFFFF_FFFF;

pub const VK_PIPELINE_STAGE_2_NONE: u64 = 0;
pub const VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT: u64 = 1 << 7;
pub const VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT: u64 = 1 << 10;
pub const VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT: u64 = 1 << 11;
pub const VK_PIPELINE_STAGE_2_ALL_TRANSFER_BIT: u64 = 1 << 12;
pub const VK_PIPELINE_STAGE_2_COPY_BIT: u64 = 1 << 32;

pub const VK_ACCESS_2_NONE: u64 = 0;
pub const VK_ACCESS_2_SHADER_READ_BIT: u64 = 1 << 5;
pub const VK_ACCESS_2_SHADER_WRITE_BIT: u64 = 1 << 6;
pub const VK_ACCESS_2_TRANSFER_READ_BIT: u64 = 1 << 11;
pub const VK_ACCESS_2_TRANSFER_WRITE_BIT: u64 = 1 << 12;
pub const VK_ACCESS_2_SHADER_SAMPLED_READ_BIT: u64 = 1 << 32;
pub const VK_ACCESS_2_SHADER_STORAGE_READ_BIT: u64 = 1 << 33;
pub const VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT: u64 = 1 << 34;

pub const VK_IMAGE_LAYOUT_UNDEFINED: u32 = 0;
pub const VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL: u32 = 5;
pub const VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: u32 = 7;

pub const VK_IMAGE_ASPECT_COLOR_BIT: u32 = 0x1;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VkPhysicalDeviceSynchronization2Features {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub synchronization2: VkBool32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VkMemoryBarrier2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_stage_mask: u64,
    pub src_access_mask: u64,
    pub dst_stage_mask: u64,
    pub dst_access_mask: u64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VkBufferMemoryBarrier2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_stage_mask: u64,
    pub src_access_mask: u64,
    pub dst_stage_mask: u64,
    pub dst_access_mask: u64,
    pub src_queue_family_index: u32,
    pub dst_queue_family_index: u32,
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VkImageSubresourceRange {
    pub aspect_mask: u32,
    pub base_mip_level: u32,
    pub level_count: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VkImageMemoryBarrier2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_stage_mask: u64,
    pub src_access_mask: u64,
    pub dst_stage_mask: u64,
    pub dst_access_mask: u64,
    pub old_layout: u32,
    pub new_layout: u32,
    pub src_queue_family_index: u32,
    pub dst_queue_family_index: u32,
    pub image: u64,
    pub subresource_range: VkImageSubresourceRange,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VkDependencyInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub dependency_flags: u32,
    pub memory_barrier_count: u32,
    pub p_memory_barriers: *const VkMemoryBarrier2,
    pub buffer_memory_barrier_count: u32,
    pub p_buffer_memory_barriers: *const VkBufferMemoryBarrier2,
    pub image_memory_barrier_count: u32,
    pub p_image_memory_barriers: *const VkImageMemoryBarrier2,
}

pub(crate) type PfnCmdPipelineBarrier2 =
    unsafe extern "system" fn(VkCommandBuffer, *const VkDependencyInfo);

/// Accumulates batched Vulkan 1.3 `synchronization2` barriers and emits a single
/// `vkCmdPipelineBarrier2` call for a command buffer.
#[derive(Default, Clone)]
pub struct Sync2BarrierBuilder {
    memory_barriers: Vec<VkMemoryBarrier2>,
    buffer_barriers: Vec<VkBufferMemoryBarrier2>,
    image_barriers: Vec<VkImageMemoryBarrier2>,
}

impl Sync2BarrierBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn memory(
        &mut self,
        src_stage_mask: u64,
        src_access_mask: u64,
        dst_stage_mask: u64,
        dst_access_mask: u64,
    ) -> &mut Self {
        self.memory_barriers.push(VkMemoryBarrier2 {
            s_type: VK_STRUCTURE_TYPE_MEMORY_BARRIER_2,
            p_next: null(),
            src_stage_mask,
            src_access_mask,
            dst_stage_mask,
            dst_access_mask,
        });
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn buffer(
        &mut self,
        buffer: u64,
        offset: u64,
        size: u64,
        src_stage_mask: u64,
        src_access_mask: u64,
        dst_stage_mask: u64,
        dst_access_mask: u64,
        src_queue_family_index: u32,
        dst_queue_family_index: u32,
    ) -> &mut Self {
        self.buffer_barriers.push(VkBufferMemoryBarrier2 {
            s_type: VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER_2,
            p_next: null(),
            src_stage_mask,
            src_access_mask,
            dst_stage_mask,
            dst_access_mask,
            src_queue_family_index,
            dst_queue_family_index,
            buffer,
            offset,
            size,
        });
        self
    }

    #[allow(clippy::too_many_arguments)]
    pub fn image_transition(
        &mut self,
        image: u64,
        base_mip_level: u32,
        level_count: u32,
        old_layout: u32,
        new_layout: u32,
        src_stage_mask: u64,
        src_access_mask: u64,
        dst_stage_mask: u64,
        dst_access_mask: u64,
    ) -> &mut Self {
        self.image_queue_transfer(
            image,
            base_mip_level,
            level_count,
            old_layout,
            new_layout,
            src_stage_mask,
            src_access_mask,
            dst_stage_mask,
            dst_access_mask,
            VK_QUEUE_FAMILY_IGNORED,
            VK_QUEUE_FAMILY_IGNORED,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn image_queue_transfer(
        &mut self,
        image: u64,
        base_mip_level: u32,
        level_count: u32,
        old_layout: u32,
        new_layout: u32,
        src_stage_mask: u64,
        src_access_mask: u64,
        dst_stage_mask: u64,
        dst_access_mask: u64,
        src_queue_family_index: u32,
        dst_queue_family_index: u32,
    ) -> &mut Self {
        self.image_barriers.push(VkImageMemoryBarrier2 {
            s_type: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2,
            p_next: null(),
            src_stage_mask,
            src_access_mask,
            dst_stage_mask,
            dst_access_mask,
            old_layout,
            new_layout,
            src_queue_family_index,
            dst_queue_family_index,
            image,
            subresource_range: VkImageSubresourceRange {
                aspect_mask: VK_IMAGE_ASPECT_COLOR_BIT,
                base_mip_level,
                level_count,
                base_array_layer: 0,
                layer_count: 1,
            },
        });
        self
    }

    pub fn is_empty(&self) -> bool {
        self.memory_barriers.is_empty()
            && self.buffer_barriers.is_empty()
            && self.image_barriers.is_empty()
    }

    pub fn barrier_counts(&self) -> (usize, usize, usize) {
        (
            self.memory_barriers.len(),
            self.buffer_barriers.len(),
            self.image_barriers.len(),
        )
    }

    /// Records all queued barriers onto `cmd` via `vkCmdPipelineBarrier2`.
    ///
    /// # Safety
    /// `cmd` must be a valid recording Vulkan command buffer and `pfn` must be a valid
    /// `vkCmdPipelineBarrier2` function pointer for the owning `VkDevice`.
    pub(crate) unsafe fn record(&self, cmd: VkCommandBuffer, pfn: PfnCmdPipelineBarrier2) {
        if self.is_empty() {
            return;
        }
        let dep = VkDependencyInfo {
            s_type: VK_STRUCTURE_TYPE_DEPENDENCY_INFO,
            p_next: null(),
            dependency_flags: 0,
            memory_barrier_count: self.memory_barriers.len() as u32,
            p_memory_barriers: if self.memory_barriers.is_empty() {
                null()
            } else {
                self.memory_barriers.as_ptr()
            },
            buffer_memory_barrier_count: self.buffer_barriers.len() as u32,
            p_buffer_memory_barriers: if self.buffer_barriers.is_empty() {
                null()
            } else {
                self.buffer_barriers.as_ptr()
            },
            image_memory_barrier_count: self.image_barriers.len() as u32,
            p_image_memory_barriers: if self.image_barriers.is_empty() {
                null()
            } else {
                self.image_barriers.as_ptr()
            },
        };
        unsafe { pfn(cmd, &dep) };
    }
}
