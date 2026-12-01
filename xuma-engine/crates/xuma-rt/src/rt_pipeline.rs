//! XUMA RT Pipeline & Shader Binding Table (SBT) layout.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RtShaderStage {
    RayGen,
    Miss,
    ClosestHit,
    AnyHit,
}

/// 64-byte aligned Shader Binding Table layout compatible with both DXR and Vulkan RT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SbtLayout {
    pub record_stride: u64,
    pub raygen_offset: u64,
    pub raygen_size: u64,
    pub miss_offset: u64,
    pub miss_size: u64,
    pub hit_offset: u64,
    pub hit_size: u64,
    pub total_bytes: u64,
}

impl SbtLayout {
    pub fn compute(
        raygen_count: u64,
        miss_count: u64,
        hit_count: u64,
        handle_size: u64,
    ) -> Self {
        let stride = align_up(handle_size.max(32), 32);
        let raygen_offset = 0;
        let raygen_size = align_up(raygen_count.max(1) * stride, 64);
        let miss_offset = raygen_offset + raygen_size;
        let miss_size = align_up(miss_count.max(1) * stride, 64);
        let hit_offset = miss_offset + miss_size;
        let hit_size = align_up(hit_count.max(1) * stride, 64);
        Self {
            record_stride: stride,
            raygen_offset,
            raygen_size,
            miss_offset,
            miss_size,
            hit_offset,
            hit_size,
            total_bytes: hit_offset + hit_size,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RtDispatchDesc {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub samples_per_pixel: u32,
}

impl RtDispatchDesc {
    pub fn primary_rays(&self) -> u64 {
        (self.width as u64) * (self.height as u64) * (self.depth.max(1) as u64) * (self.samples_per_pixel as u64)
    }
}

fn align_up(v: u64, align: u64) -> u64 {
    (v + align - 1) & !(align - 1)
}
