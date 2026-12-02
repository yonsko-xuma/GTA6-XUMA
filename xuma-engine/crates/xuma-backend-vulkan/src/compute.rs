//! Vulkan 1.3 Compute Pipeline + self-contained SPIR-V 1.3 Morton 8x8 GPU Detiler.
//!
//! Zero external shader compiler (`glslang`/`shaderc`) required: emits a spec-compliant
//! SPIR-V 1.3 `GLCompute` module (`LocalSize 8x8x1`) directly in Rust and dispatches it
//! on the Vulkan device, synchronized via Timeline Semaphores.

use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};
use std::time::Instant;

use xuma_hal::{HalError, MemoryTier};
use xuma_telemetry::{FrameTimeRecorder, FrameTimeStats};

use crate::{
    VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO,
    VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, VK_SUCCESS, VkBuffer, VkBufferCopy,
    VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandPool,
    VkCommandPoolCreateInfo, VkDevice, VkDeviceSize, VkResult, VkSemaphoreWaitInfo, VkSubmitInfo,
    VkTimelineSemaphoreSubmitInfo, VulkanDevice, load_dev_fn,
};

type VkShaderModule = u64;
type VkDescriptorSetLayout = u64;
type VkPipelineLayout = u64;
type VkPipeline = u64;
type VkDescriptorPool = u64;
type VkDescriptorSet = u64;

const VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO: u32 = 16;
const VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO: u32 = 29;
const VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO: u32 = 18;
const VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO: u32 = 30;
const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO: u32 = 32;
const VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO: u32 = 33;
const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO: u32 = 34;
const VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET: u32 = 35;

const VK_SHADER_STAGE_COMPUTE_BIT: u32 = 0x20;
const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER: u32 = 7;
const VK_PIPELINE_BIND_POINT_COMPUTE: u32 = 1;

#[repr(C)]
struct VkShaderModuleCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    code_size: usize,
    p_code: *const u32,
}

#[repr(C)]
struct VkDescriptorSetLayoutBinding {
    binding: u32,
    descriptor_type: u32,
    descriptor_count: u32,
    stage_flags: u32,
    p_immutable_samplers: *const u64,
}

#[repr(C)]
struct VkDescriptorSetLayoutCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    binding_count: u32,
    p_bindings: *const VkDescriptorSetLayoutBinding,
}

#[repr(C)]
struct VkPushConstantRange {
    stage_flags: u32,
    offset: u32,
    size: u32,
}

#[repr(C)]
struct VkPipelineLayoutCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    set_layout_count: u32,
    p_set_layouts: *const VkDescriptorSetLayout,
    push_constant_range_count: u32,
    p_push_constant_ranges: *const VkPushConstantRange,
}

#[repr(C)]
struct VkPipelineShaderStageCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    stage: u32,
    module: VkShaderModule,
    p_name: *const c_char,
    p_specialization_info: *const c_void,
}

#[repr(C)]
struct VkComputePipelineCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    stage: VkPipelineShaderStageCreateInfo,
    layout: VkPipelineLayout,
    base_pipeline_handle: VkPipeline,
    base_pipeline_index: i32,
}

#[repr(C)]
struct VkDescriptorPoolSize {
    ty: u32,
    descriptor_count: u32,
}

#[repr(C)]
struct VkDescriptorPoolCreateInfo {
    s_type: u32,
    p_next: *const c_void,
    flags: u32,
    max_sets: u32,
    pool_size_count: u32,
    p_pool_sizes: *const VkDescriptorPoolSize,
}

#[repr(C)]
struct VkDescriptorSetAllocateInfo {
    s_type: u32,
    p_next: *const c_void,
    descriptor_pool: VkDescriptorPool,
    descriptor_set_count: u32,
    p_set_layouts: *const VkDescriptorSetLayout,
}

#[repr(C)]
struct VkDescriptorBufferInfo {
    buffer: VkBuffer,
    offset: VkDeviceSize,
    range: VkDeviceSize,
}

#[repr(C)]
struct VkWriteDescriptorSet {
    s_type: u32,
    p_next: *const c_void,
    dst_set: VkDescriptorSet,
    dst_binding: u32,
    dst_array_element: u32,
    descriptor_count: u32,
    descriptor_type: u32,
    p_image_info: *const c_void,
    p_buffer_info: *const VkDescriptorBufferInfo,
    p_texel_buffer_view: *const u64,
}

type PfnCreateShaderModule = unsafe extern "system" fn(
    VkDevice,
    *const VkShaderModuleCreateInfo,
    *const c_void,
    *mut VkShaderModule,
) -> VkResult;
type PfnDestroyShaderModule = unsafe extern "system" fn(VkDevice, VkShaderModule, *const c_void);
type PfnCreateDescSetLayout = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorSetLayoutCreateInfo,
    *const c_void,
    *mut VkDescriptorSetLayout,
) -> VkResult;
type PfnDestroyDescSetLayout =
    unsafe extern "system" fn(VkDevice, VkDescriptorSetLayout, *const c_void);
type PfnCreatePipelineLayout = unsafe extern "system" fn(
    VkDevice,
    *const VkPipelineLayoutCreateInfo,
    *const c_void,
    *mut VkPipelineLayout,
) -> VkResult;
type PfnDestroyPipelineLayout =
    unsafe extern "system" fn(VkDevice, VkPipelineLayout, *const c_void);
type PfnCreateComputePipelines = unsafe extern "system" fn(
    VkDevice,
    u64,
    u32,
    *const VkComputePipelineCreateInfo,
    *const c_void,
    *mut VkPipeline,
) -> VkResult;
type PfnDestroyPipeline = unsafe extern "system" fn(VkDevice, VkPipeline, *const c_void);
type PfnCreateDescPool = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorPoolCreateInfo,
    *const c_void,
    *mut VkDescriptorPool,
) -> VkResult;
type PfnDestroyDescPool = unsafe extern "system" fn(VkDevice, VkDescriptorPool, *const c_void);
type PfnAllocDescSets = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorSetAllocateInfo,
    *mut VkDescriptorSet,
) -> VkResult;
type PfnUpdateDescSets = unsafe extern "system" fn(
    VkDevice,
    u32,
    *const VkWriteDescriptorSet,
    u32,
    *const c_void,
);
type PfnCmdBindPipeline = unsafe extern "system" fn(VkCommandBuffer, u32, VkPipeline);
type PfnCmdBindDescSets = unsafe extern "system" fn(
    VkCommandBuffer,
    u32,
    VkPipelineLayout,
    u32,
    u32,
    *const VkDescriptorSet,
    u32,
    *const u32,
);
type PfnCmdPushConstants =
    unsafe extern "system" fn(VkCommandBuffer, VkPipelineLayout, u32, u32, u32, *const c_void);
type PfnCmdDispatch = unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32);

/// Result of a Vulkan Compute GPU detiling benchmark + verification run.
#[derive(Clone, Debug)]
pub struct ComputeDetileResult {
    pub width: u32,
    pub height: u32,
    pub iterations: usize,
    pub avg_ms: f64,
    pub p99_ms: f64,
    pub throughput_gb_s: f64,
    pub verified_exact: bool,
    pub stats: FrameTimeStats,
}

/// Telemetry from Phase F4 3-queue async pipeline:
/// DMA Upload -> Dedicated Async Compute Detile -> DMA Readback + Sparse Mip-Tile Promotion (`sync2`).
#[derive(Clone, Debug)]
pub struct Async3QueueReport {
    pub width: u32,
    pub height: u32,
    pub dedicated_dma_queue: bool,
    pub dedicated_compute_queue: bool,
    pub dedicated_sparse_queue: bool,
    pub used_sync2: bool,
    pub sparse_vram_saved_pct: f64,
    pub total_ms: f64,
    pub verified_exact: bool,
}

/// Emits a valid SPIR-V 1.3 compute shader (`LocalSize 8x8x1`) that performs
/// exact 2D 8x8 Morton micro-tile detiling on 32-bit texels.
pub fn emit_morton_detile_spirv() -> Vec<u32> {
    let mut w = Vec::with_capacity(256);
    let op = |out: &mut Vec<u32>, opcode: u16, operands: &[u32]| {
        let word_count = (1 + operands.len()) as u32;
        out.push((word_count << 16) | (opcode as u32));
        out.extend_from_slice(operands);
    };

    // ID allocation
    const MAIN: u32 = 1;
    const VOID: u32 = 2;
    const FN_VOID: u32 = 3;
    const U32: u32 = 4;
    const V3U32: u32 = 5;
    const PTR_IN_V3U32: u32 = 6;
    const PTR_IN_U32: u32 = 7;
    const GL_GID: u32 = 8;
    const U32_RT_ARR: u32 = 9;
    const SSBO_STRUCT: u32 = 10;
    const PTR_SSBO: u32 = 11;
    const PTR_SSBO_U32: u32 = 12;
    const BUF_SRC: u32 = 13;
    const BUF_DST: u32 = 14;
    const PC_STRUCT: u32 = 15;
    const PTR_PC: u32 = 16;
    const PTR_PC_U32: u32 = 17;
    const PC_VAR: u32 = 18;
    const BOOL: u32 = 19;
    const C0: u32 = 20;
    const C1: u32 = 21;
    const C2: u32 = 22;
    const C3: u32 = 23;
    const C4: u32 = 24;
    const C7: u32 = 25;
    const C64: u32 = 26;

    const LBL_ENTRY: u32 = 27;
    const LBL_RET: u32 = 28;
    const LBL_BODY: u32 = 29;

    const P_GX: u32 = 30;
    const X: u32 = 31;
    const P_GY: u32 = 32;
    const Y: u32 = 33;
    const P_W: u32 = 34;
    const WIDTH: u32 = 35;
    const P_H: u32 = 36;
    const HEIGHT: u32 = 37;
    const CMP_X: u32 = 38;
    const CMP_Y: u32 = 39;
    const OOB: u32 = 40;

    const TX: u32 = 41;
    const LX: u32 = 42;
    const TY: u32 = 43;
    const LY: u32 = 44;
    const TILES_X: u32 = 45;

    const B0: u32 = 46;
    const B1_A: u32 = 47;
    const B1: u32 = 48;
    const B2_A: u32 = 49;
    const B2: u32 = 50;
    const B3_A: u32 = 51;
    const B3: u32 = 52;
    const B4_A: u32 = 53;
    const B4: u32 = 54;
    const B5_A: u32 = 55;
    const B5: u32 = 56;
    const M1: u32 = 57;
    const M2: u32 = 58;
    const M3: u32 = 59;
    const M4: u32 = 60;
    const M: u32 = 61;

    const TILE_ROW: u32 = 62;
    const TILE_ID: u32 = 63;
    const TILE_BASE: u32 = 64;
    const SRC_IDX: u32 = 65;
    const ROW_OFF: u32 = 66;
    const DST_IDX: u32 = 67;
    const P_SRC: u32 = 68;
    const VAL: u32 = 69;
    const P_DST: u32 = 70;
    const BOUND: u32 = 71;

    // Header: Magic, SPIR-V 1.3, Generator, Bound, Schema
    w.extend_from_slice(&[0x0723_0203, 0x0001_0300, 0, BOUND, 0]);

    // OpCapability Shader (17)
    op(&mut w, 17, &[1]);
    // OpMemoryModel Logical GLSL450 (14)
    op(&mut w, 14, &[0, 1]);
    // OpEntryPoint GLCompute %main "main" %gl_gid (15)
    // "main\0" packed little-endian: 'm','a','i','n' = 0x6E69_616D, plus '\0' word 0x0000_0000
    op(&mut w, 15, &[5, MAIN, 0x6E69_616D, 0, GL_GID]);
    // OpExecutionMode %main LocalSize 8 8 1 (16)
    op(&mut w, 16, &[MAIN, 17, 8, 8, 1]);

    // Decorations (71 = OpDecorate, 72 = OpMemberDecorate)
    op(&mut w, 71, &[GL_GID, 11, 28]); // BuiltIn GlobalInvocationId
    op(&mut w, 71, &[U32_RT_ARR, 6, 4]); // ArrayStride 4
    op(&mut w, 71, &[SSBO_STRUCT, 2]); // Block
    op(&mut w, 72, &[SSBO_STRUCT, 0, 35, 0]); // Member 0 Offset 0
    op(&mut w, 71, &[BUF_SRC, 34, 0]); // DescriptorSet 0
    op(&mut w, 71, &[BUF_SRC, 33, 0]); // Binding 0
    op(&mut w, 71, &[BUF_SRC, 24]); // NonWritable
    op(&mut w, 71, &[BUF_DST, 34, 0]); // DescriptorSet 0
    op(&mut w, 71, &[BUF_DST, 33, 1]); // Binding 1
    op(&mut w, 71, &[BUF_DST, 25]); // NonReadable
    op(&mut w, 71, &[PC_STRUCT, 2]); // Block
    op(&mut w, 72, &[PC_STRUCT, 0, 35, 0]); // width Offset 0
    op(&mut w, 72, &[PC_STRUCT, 1, 35, 4]); // height Offset 4

    // Types
    op(&mut w, 19, &[VOID]); // OpTypeVoid
    op(&mut w, 33, &[FN_VOID, VOID]); // OpTypeFunction
    op(&mut w, 21, &[U32, 32, 0]); // OpTypeInt 32 unsigned
    op(&mut w, 23, &[V3U32, U32, 3]); // OpTypeVector
    op(&mut w, 32, &[PTR_IN_V3U32, 1, V3U32]); // Input
    op(&mut w, 32, &[PTR_IN_U32, 1, U32]); // Input
    op(&mut w, 29, &[U32_RT_ARR, U32]); // OpTypeRuntimeArray
    op(&mut w, 30, &[SSBO_STRUCT, U32_RT_ARR]); // OpTypeStruct
    op(&mut w, 32, &[PTR_SSBO, 12, SSBO_STRUCT]); // StorageBuffer (12)
    op(&mut w, 32, &[PTR_SSBO_U32, 12, U32]); // StorageBuffer
    op(&mut w, 30, &[PC_STRUCT, U32, U32]); // OpTypeStruct
    op(&mut w, 32, &[PTR_PC, 9, PC_STRUCT]); // PushConstant (9)
    op(&mut w, 32, &[PTR_PC_U32, 9, U32]); // PushConstant
    op(&mut w, 20, &[BOOL]); // OpTypeBool

    // Constants (43 = OpConstant)
    op(&mut w, 43, &[U32, C0, 0]);
    op(&mut w, 43, &[U32, C1, 1]);
    op(&mut w, 43, &[U32, C2, 2]);
    op(&mut w, 43, &[U32, C3, 3]);
    op(&mut w, 43, &[U32, C4, 4]);
    op(&mut w, 43, &[U32, C7, 7]);
    op(&mut w, 43, &[U32, C64, 64]);

    // Global variables (59 = OpVariable)
    op(&mut w, 59, &[PTR_IN_V3U32, GL_GID, 1]); // Input
    op(&mut w, 59, &[PTR_SSBO, BUF_SRC, 12]); // StorageBuffer
    op(&mut w, 59, &[PTR_SSBO, BUF_DST, 12]); // StorageBuffer
    op(&mut w, 59, &[PTR_PC, PC_VAR, 9]); // PushConstant

    // Function %main
    op(&mut w, 54, &[VOID, MAIN, 0, FN_VOID]); // OpFunction
    op(&mut w, 248, &[LBL_ENTRY]); // OpLabel

    // x = gl_gid.x, y = gl_gid.y
    op(&mut w, 65, &[PTR_IN_U32, P_GX, GL_GID, C0]); // OpAccessChain
    op(&mut w, 61, &[U32, X, P_GX]); // OpLoad
    op(&mut w, 65, &[PTR_IN_U32, P_GY, GL_GID, C1]);
    op(&mut w, 61, &[U32, Y, P_GY]);

    // width = pc.width, height = pc.height
    op(&mut w, 65, &[PTR_PC_U32, P_W, PC_VAR, C0]);
    op(&mut w, 61, &[U32, WIDTH, P_W]);
    op(&mut w, 65, &[PTR_PC_U32, P_H, PC_VAR, C1]);
    op(&mut w, 61, &[U32, HEIGHT, P_H]);

    // if (x >= width || y >= height) return;
    op(&mut w, 174, &[BOOL, CMP_X, X, WIDTH]); // OpUGreaterThanEqual
    op(&mut w, 174, &[BOOL, CMP_Y, Y, HEIGHT]);
    op(&mut w, 166, &[BOOL, OOB, CMP_X, CMP_Y]); // OpLogicalOr
    op(&mut w, 247, &[LBL_BODY, 0]); // OpSelectionMerge
    op(&mut w, 250, &[OOB, LBL_RET, LBL_BODY]); // OpBranchConditional

    op(&mut w, 248, &[LBL_RET]);
    op(&mut w, 253, &[]); // OpReturn

    op(&mut w, 248, &[LBL_BODY]);
    op(&mut w, 194, &[U32, TX, X, C3]); // OpShiftRightLogical
    op(&mut w, 199, &[U32, LX, X, C7]); // OpBitwiseAnd
    op(&mut w, 194, &[U32, TY, Y, C3]);
    op(&mut w, 199, &[U32, LY, Y, C7]);
    op(&mut w, 194, &[U32, TILES_X, WIDTH, C3]);

    // m = (lx & 1) | ((ly & 1) << 1) | ((lx & 2) << 1) | ((ly & 2) << 2) | ((lx & 4) << 2) | ((ly & 4) << 3)
    op(&mut w, 199, &[U32, B0, LX, C1]);
    op(&mut w, 199, &[U32, B1_A, LY, C1]);
    op(&mut w, 196, &[U32, B1, B1_A, C1]); // OpShiftLeftLogical
    op(&mut w, 199, &[U32, B2_A, LX, C2]);
    op(&mut w, 196, &[U32, B2, B2_A, C1]);
    op(&mut w, 199, &[U32, B3_A, LY, C2]);
    op(&mut w, 196, &[U32, B3, B3_A, C2]);
    op(&mut w, 199, &[U32, B4_A, LX, C4]);
    op(&mut w, 196, &[U32, B4, B4_A, C2]);
    op(&mut w, 199, &[U32, B5_A, LY, C4]);
    op(&mut w, 196, &[U32, B5, B5_A, C3]);

    op(&mut w, 197, &[U32, M1, B0, B1]); // OpBitwiseOr
    op(&mut w, 197, &[U32, M2, M1, B2]);
    op(&mut w, 197, &[U32, M3, M2, B3]);
    op(&mut w, 197, &[U32, M4, M3, B4]);
    op(&mut w, 197, &[U32, M, M4, B5]);

    // src_idx = (ty * tiles_x + tx) * 64 + m
    op(&mut w, 132, &[U32, TILE_ROW, TY, TILES_X]); // OpIMul
    op(&mut w, 128, &[U32, TILE_ID, TILE_ROW, TX]); // OpIAdd
    op(&mut w, 132, &[U32, TILE_BASE, TILE_ID, C64]);
    op(&mut w, 128, &[U32, SRC_IDX, TILE_BASE, M]);

    // dst_idx = y * width + x
    op(&mut w, 132, &[U32, ROW_OFF, Y, WIDTH]);
    op(&mut w, 128, &[U32, DST_IDX, ROW_OFF, X]);

    // dst[dst_idx] = src[src_idx]
    op(&mut w, 65, &[PTR_SSBO_U32, P_SRC, BUF_SRC, C0, SRC_IDX]);
    op(&mut w, 61, &[U32, VAL, P_SRC]);
    op(&mut w, 65, &[PTR_SSBO_U32, P_DST, BUF_DST, C0, DST_IDX]);
    op(&mut w, 62, &[P_DST, VAL]); // OpStore
    op(&mut w, 253, &[]); // OpReturn
    op(&mut w, 56, &[]); // OpFunctionEnd

    w
}

impl VulkanDevice {
    /// Dispatches the SPIR-V 1.3 Morton 8x8 GPU detile compute shader on real Vulkan hardware
    /// (on the dedicated Async Compute queue when exposed by the adapter),
    /// verifies byte-for-byte output against `expected_linear`, and returns real measured latency.
    pub fn bench_compute_detile(
        &self,
        tiled_input: &[u32],
        expected_linear: &[u32],
        width: u32,
        height: u32,
        iterations: usize,
    ) -> Result<ComputeDetileResult, HalError> {
        let iterations = iterations.max(4);
        let byte_len = (tiled_input.len() * 4) as u64;

        let create_shader: PfnCreateShaderModule =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateShaderModule") }?;
        let destroy_shader: PfnDestroyShaderModule =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyShaderModule") }?;
        let create_dsl: PfnCreateDescSetLayout = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                self.device,
                c"vkCreateDescriptorSetLayout",
            )
        }?;
        let destroy_dsl: PfnDestroyDescSetLayout = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                self.device,
                c"vkDestroyDescriptorSetLayout",
            )
        }?;
        let create_pl: PfnCreatePipelineLayout =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreatePipelineLayout") }?;
        let destroy_pl: PfnDestroyPipelineLayout =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyPipelineLayout") }?;
        let create_cp: PfnCreateComputePipelines =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateComputePipelines") }?;
        let destroy_pipe: PfnDestroyPipeline =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyPipeline") }?;
        let create_dp: PfnCreateDescPool =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateDescriptorPool") }?;
        let destroy_dp: PfnDestroyDescPool =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyDescriptorPool") }?;
        let alloc_ds: PfnAllocDescSets =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkAllocateDescriptorSets") }?;
        let update_ds: PfnUpdateDescSets =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkUpdateDescriptorSets") }?;
        let bind_pipe: PfnCmdBindPipeline =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdBindPipeline") }?;
        let bind_ds: PfnCmdBindDescSets =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdBindDescriptorSets") }?;
        let push_const: PfnCmdPushConstants =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdPushConstants") }?;
        let dispatch: PfnCmdDispatch =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdDispatch") }?;

        // 1. Shader module
        let spirv = emit_morton_detile_spirv();
        let sm_ci = VkShaderModuleCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            code_size: spirv.len() * 4,
            p_code: spirv.as_ptr(),
        };
        let mut shader: VkShaderModule = 0;
        let res = unsafe { create_shader(self.device, &sm_ci, null(), &mut shader) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateShaderModule: {res}")));
        }

        // 2. Descriptor set layout (binding 0 = src SSBO, binding 1 = dst SSBO)
        let bindings = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
        ];
        let dsl_ci = VkDescriptorSetLayoutCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            p_next: null(),
            flags: 0,
            binding_count: 2,
            p_bindings: bindings.as_ptr(),
        };
        let mut dsl: VkDescriptorSetLayout = 0;
        let res = unsafe { create_dsl(self.device, &dsl_ci, null(), &mut dsl) };
        if res != VK_SUCCESS {
            unsafe { destroy_shader(self.device, shader, null()) };
            return Err(HalError::Backend(format!(
                "vkCreateDescriptorSetLayout: {res}"
            )));
        }

        // 3. Pipeline layout (8-byte push constants: width, height)
        let pc_range = VkPushConstantRange {
            stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
            offset: 0,
            size: 8,
        };
        let pl_ci = VkPipelineLayoutCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            p_next: null(),
            flags: 0,
            set_layout_count: 1,
            p_set_layouts: &dsl,
            push_constant_range_count: 1,
            p_push_constant_ranges: &pc_range,
        };
        let mut pipe_layout: VkPipelineLayout = 0;
        let res = unsafe { create_pl(self.device, &pl_ci, null(), &mut pipe_layout) };
        if res != VK_SUCCESS {
            unsafe {
                destroy_dsl(self.device, dsl, null());
                destroy_shader(self.device, shader, null());
            }
            return Err(HalError::Backend(format!("vkCreatePipelineLayout: {res}")));
        }

        // 4. Compute pipeline
        let cp_ci = VkComputePipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            stage: VkPipelineShaderStageCreateInfo {
                s_type: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_COMPUTE_BIT,
                module: shader,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            layout: pipe_layout,
            base_pipeline_handle: 0,
            base_pipeline_index: -1,
        };
        let mut pipeline: VkPipeline = 0;
        let res = unsafe { create_cp(self.device, 0, 1, &cp_ci, null(), &mut pipeline) };
        if res != VK_SUCCESS {
            unsafe {
                destroy_pl(self.device, pipe_layout, null());
                destroy_dsl(self.device, dsl, null());
                destroy_shader(self.device, shader, null());
            }
            return Err(HalError::Backend(format!("vkCreateComputePipelines: {res}")));
        }

        // 5. Buffers: ReBAR (or HostStaging) src, LocalVram dst (or HostReadback for verify)
        let src_tier = if self.caps.gpu_upload_rebar {
            MemoryTier::UploadReBar
        } else {
            MemoryTier::HostStaging
        };
        let src = self.alloc_raw_buffer(byte_len, src_tier)?;
        let dst = self.alloc_raw_buffer(byte_len, MemoryTier::HostReadback)?;

        // Upload tiled input once into src
        let mut src_ptr: *mut c_void = null_mut();
        unsafe {
            (self.fns.map_mem)(self.device, src.memory, 0, byte_len, 0, &mut src_ptr);
            std::ptr::copy_nonoverlapping(
                tiled_input.as_ptr().cast::<u8>(),
                src_ptr.cast::<u8>(),
                byte_len as usize,
            );
            (self.fns.unmap_mem)(self.device, src.memory);
        }

        // 6. Descriptor pool + set
        let pool_size = VkDescriptorPoolSize {
            ty: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            descriptor_count: 2,
        };
        let dp_ci = VkDescriptorPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            p_next: null(),
            flags: 0,
            max_sets: 1,
            pool_size_count: 1,
            p_pool_sizes: &pool_size,
        };
        let mut desc_pool: VkDescriptorPool = 0;
        unsafe { create_dp(self.device, &dp_ci, null(), &mut desc_pool) };

        let ds_ai = VkDescriptorSetAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            p_next: null(),
            descriptor_pool: desc_pool,
            descriptor_set_count: 1,
            p_set_layouts: &dsl,
        };
        let mut desc_set: VkDescriptorSet = 0;
        unsafe { alloc_ds(self.device, &ds_ai, &mut desc_set) };

        let src_info = VkDescriptorBufferInfo {
            buffer: src.buffer,
            offset: 0,
            range: byte_len,
        };
        let dst_info = VkDescriptorBufferInfo {
            buffer: dst.buffer,
            offset: 0,
            range: byte_len,
        };
        let writes = [
            VkWriteDescriptorSet {
                s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                p_next: null(),
                dst_set: desc_set,
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(),
                p_buffer_info: &src_info,
                p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                p_next: null(),
                dst_set: desc_set,
                dst_binding: 1,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(),
                p_buffer_info: &dst_info,
                p_texel_buffer_view: null(),
            },
        ];
        unsafe { update_ds(self.device, 2, writes.as_ptr(), 0, null()) };

        // 7. Command pool + buffer + timeline semaphore (dedicated compute queue)
        let cp_pool_ci = VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            p_next: null(),
            flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queue_family_index: self.compute_family,
        };
        let mut cmd_pool: VkCommandPool = 0;
        unsafe { (self.fns.create_pool)(self.device, &cp_pool_ci, null(), &mut cmd_pool) };

        let cmd_ai = VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: null(),
            command_pool: cmd_pool,
            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
            command_buffer_count: 1,
        };
        let mut cmd: VkCommandBuffer = null_mut();
        unsafe { (self.fns.alloc_cmds)(self.device, &cmd_ai, &mut cmd) };
        let sem = self.create_timeline_sem(0)?;

        let dims = [width, height];
        let gx = width.div_ceil(8);
        let gy = height.div_ceil(8);
        let mut recorder = FrameTimeRecorder::new(iterations);
        let mut total_ms = 0.0f64;

        for i in 0..(iterations + 2) {
            let val = (i + 1) as u64;
            let t0 = Instant::now();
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
                bind_pipe(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
                bind_ds(
                    cmd,
                    VK_PIPELINE_BIND_POINT_COMPUTE,
                    pipe_layout,
                    0,
                    1,
                    &desc_set,
                    0,
                    null(),
                );
                push_const(
                    cmd,
                    pipe_layout,
                    VK_SHADER_STAGE_COMPUTE_BIT,
                    0,
                    8,
                    dims.as_ptr().cast(),
                );
                dispatch(cmd, gx, gy, 1);
                (self.fns.end_cmd)(cmd);
                let sres = (self.fns.queue_submit)(self.compute_queue, 1, &submit, 0);
                if sres != VK_SUCCESS {
                    return Err(HalError::Backend(format!("vkQueueSubmit compute: {sres}")));
                }
            }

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

            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if i >= 2 {
                total_ms += ms;
                recorder.push_ms(ms);
            }
        }

        // Verify byte-for-byte output against CPU reference
        let mut dst_ptr: *mut c_void = null_mut();
        let mut actual = vec![0u32; expected_linear.len()];
        unsafe {
            (self.fns.map_mem)(self.device, dst.memory, 0, byte_len, 0, &mut dst_ptr);
            std::ptr::copy_nonoverlapping(
                dst_ptr.cast::<u8>(),
                actual.as_mut_ptr().cast::<u8>(),
                byte_len as usize,
            );
            (self.fns.unmap_mem)(self.device, dst.memory);
        }
        let verified_exact = actual == expected_linear;

        // Clean reverse release
        unsafe {
            (self.fns.destroy_sem)(self.device, sem, null());
            (self.fns.destroy_pool)(self.device, cmd_pool, null());
            destroy_dp(self.device, desc_pool, null());
            (self.fns.destroy_buffer)(self.device, dst.buffer, null());
            (self.fns.free_mem)(self.device, dst.memory, null());
            (self.fns.destroy_buffer)(self.device, src.buffer, null());
            (self.fns.free_mem)(self.device, src.memory, null());
            destroy_pipe(self.device, pipeline, null());
            destroy_pl(self.device, pipe_layout, null());
            destroy_dsl(self.device, dsl, null());
            destroy_shader(self.device, shader, null());
        }

        let avg_ms = total_ms / (iterations as f64);
        let stats = recorder.compute_stats();
        let gb = (byte_len as f64) / (1024.0 * 1024.0 * 1024.0);
        let throughput_gb_s = if avg_ms > 0.0 {
            gb / (avg_ms / 1000.0)
        } else {
            0.0
        };

        Ok(ComputeDetileResult {
            width,
            height,
            iterations,
            avg_ms,
            p99_ms: stats.p99_ms,
            throughput_gb_s,
            verified_exact,
            stats,
        })
    }

    /// Executes an end-to-end Phase F4 multi-queue pipeline without host waits between stages:
    /// 1. `dma_queue`: uploads Morton-tiled input from host staging into `LocalVram` (`sig=1`),
    /// 2. `compute_queue`: waits `1`, dispatches SPIR-V 1.3 Morton 8x8 detiler into `LocalVram` (`sig=2`),
    /// 3. `dma_queue`: waits `2`, copies detiled output to `HostReadback` (`sig=3`),
    /// 4. Also verifies `verify_async_sparse_tile_promotion_with_sync2` and checks exact output bytes.
    pub fn verify_f4_async_3queue_detile_and_sparse_promote(
        &self,
        tiled_input: &[u32],
        expected_linear: &[u32],
        width: u32,
        height: u32,
    ) -> Result<Async3QueueReport, HalError> {
        let byte_len = (tiled_input.len() * 4) as u64;
        if tiled_input.len() != expected_linear.len() || byte_len == 0 {
            return Err(HalError::Backend("invalid detile buffer dimensions".to_string()));
        }

        let create_shader: PfnCreateShaderModule =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateShaderModule") }?;
        let destroy_shader: PfnDestroyShaderModule =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyShaderModule") }?;
        let create_dsl: PfnCreateDescSetLayout = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                self.device,
                c"vkCreateDescriptorSetLayout",
            )
        }?;
        let destroy_dsl: PfnDestroyDescSetLayout = unsafe {
            load_dev_fn(
                self.get_dev_proc,
                self.device,
                c"vkDestroyDescriptorSetLayout",
            )
        }?;
        let create_pl: PfnCreatePipelineLayout =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreatePipelineLayout") }?;
        let destroy_pl: PfnDestroyPipelineLayout =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyPipelineLayout") }?;
        let create_cp: PfnCreateComputePipelines =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateComputePipelines") }?;
        let destroy_pipe: PfnDestroyPipeline =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyPipeline") }?;
        let create_dp: PfnCreateDescPool =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCreateDescriptorPool") }?;
        let destroy_dp: PfnDestroyDescPool =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkDestroyDescriptorPool") }?;
        let alloc_ds: PfnAllocDescSets =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkAllocateDescriptorSets") }?;
        let update_ds: PfnUpdateDescSets =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkUpdateDescriptorSets") }?;
        let bind_pipe: PfnCmdBindPipeline =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdBindPipeline") }?;
        let bind_ds: PfnCmdBindDescSets =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdBindDescriptorSets") }?;
        let push_const: PfnCmdPushConstants =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdPushConstants") }?;
        let dispatch: PfnCmdDispatch =
            unsafe { load_dev_fn(self.get_dev_proc, self.device, c"vkCmdDispatch") }?;

        struct Guard<'a> {
            dev: &'a VulkanDevice,
            destroy_shader: PfnDestroyShaderModule,
            destroy_dsl: PfnDestroyDescSetLayout,
            destroy_pl: PfnDestroyPipelineLayout,
            destroy_pipe: PfnDestroyPipeline,
            destroy_dp: PfnDestroyDescPool,
            shader: VkShaderModule,
            dsl: VkDescriptorSetLayout,
            pipe_layout: VkPipelineLayout,
            pipeline: VkPipeline,
            desc_pool: VkDescriptorPool,
            dma_pool: VkCommandPool,
            cmp_pool: VkCommandPool,
            sem: u64,
            stage: Option<crate::VkBufferAlloc>,
            src_dev: Option<crate::VkBufferAlloc>,
            dst_dev: Option<crate::VkBufferAlloc>,
            readback: Option<crate::VkBufferAlloc>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                unsafe {
                    if self.sem != 0 {
                        (self.dev.fns.destroy_sem)(self.dev.device, self.sem, null());
                    }
                    if self.cmp_pool != 0 {
                        (self.dev.fns.destroy_pool)(self.dev.device, self.cmp_pool, null());
                    }
                    if self.dma_pool != 0 {
                        (self.dev.fns.destroy_pool)(self.dev.device, self.dma_pool, null());
                    }
                    if self.desc_pool != 0 {
                        (self.destroy_dp)(self.dev.device, self.desc_pool, null());
                    }
                    for b in [
                        self.readback.take(),
                        self.dst_dev.take(),
                        self.src_dev.take(),
                        self.stage.take(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        (self.dev.fns.destroy_buffer)(self.dev.device, b.buffer, null());
                        (self.dev.fns.free_mem)(self.dev.device, b.memory, null());
                    }
                    if self.pipeline != 0 {
                        (self.destroy_pipe)(self.dev.device, self.pipeline, null());
                    }
                    if self.pipe_layout != 0 {
                        (self.destroy_pl)(self.dev.device, self.pipe_layout, null());
                    }
                    if self.dsl != 0 {
                        (self.destroy_dsl)(self.dev.device, self.dsl, null());
                    }
                    if self.shader != 0 {
                        (self.destroy_shader)(self.dev.device, self.shader, null());
                    }
                }
            }
        }

        let mut g = Guard {
            dev: self,
            destroy_shader,
            destroy_dsl,
            destroy_pl,
            destroy_pipe,
            destroy_dp,
            shader: 0,
            dsl: 0,
            pipe_layout: 0,
            pipeline: 0,
            desc_pool: 0,
            dma_pool: 0,
            cmp_pool: 0,
            sem: 0,
            stage: None,
            src_dev: None,
            dst_dev: None,
            readback: None,
        };

        let spirv = emit_morton_detile_spirv();
        let res = unsafe {
            create_shader(
                self.device,
                &VkShaderModuleCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    code_size: spirv.len() * 4,
                    p_code: spirv.as_ptr(),
                },
                null(),
                &mut g.shader,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateShaderModule: {res}")));
        }

        let bindings = [
            VkDescriptorSetLayoutBinding {
                binding: 0,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
            VkDescriptorSetLayoutBinding {
                binding: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                descriptor_count: 1,
                stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
                p_immutable_samplers: null(),
            },
        ];
        let res = unsafe {
            create_dsl(
                self.device,
                &VkDescriptorSetLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    binding_count: 2,
                    p_bindings: bindings.as_ptr(),
                },
                null(),
                &mut g.dsl,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateDescriptorSetLayout: {res}")));
        }

        let pc_range = VkPushConstantRange {
            stage_flags: VK_SHADER_STAGE_COMPUTE_BIT,
            offset: 0,
            size: 8,
        };
        let res = unsafe {
            create_pl(
                self.device,
                &VkPipelineLayoutCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    set_layout_count: 1,
                    p_set_layouts: &g.dsl,
                    push_constant_range_count: 1,
                    p_push_constant_ranges: &pc_range,
                },
                null(),
                &mut g.pipe_layout,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreatePipelineLayout: {res}")));
        }

        let cp_ci = VkComputePipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            p_next: null(),
            flags: 0,
            stage: VkPipelineShaderStageCreateInfo {
                s_type: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                p_next: null(),
                flags: 0,
                stage: VK_SHADER_STAGE_COMPUTE_BIT,
                module: g.shader,
                p_name: c"main".as_ptr(),
                p_specialization_info: null(),
            },
            layout: g.pipe_layout,
            base_pipeline_handle: 0,
            base_pipeline_index: -1,
        };
        let res = unsafe { create_cp(self.device, 0, 1, &cp_ci, null(), &mut g.pipeline) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateComputePipelines: {res}")));
        }

        let stage = self.alloc_raw_buffer(byte_len, MemoryTier::HostStaging)?;
        let src_dev = self.alloc_raw_buffer(byte_len, MemoryTier::LocalVram)?;
        let dst_dev = self.alloc_raw_buffer(byte_len, MemoryTier::LocalVram)?;
        let readback = self.alloc_raw_buffer(byte_len, MemoryTier::HostReadback)?;

        let mut sp: *mut c_void = null_mut();
        unsafe {
            (self.fns.map_mem)(self.device, stage.memory, 0, byte_len, 0, &mut sp);
            std::ptr::copy_nonoverlapping(
                tiled_input.as_ptr().cast::<u8>(),
                sp.cast::<u8>(),
                byte_len as usize,
            );
            (self.fns.unmap_mem)(self.device, stage.memory);
        }

        let src_buf = src_dev.buffer;
        let dst_buf = dst_dev.buffer;
        let stage_buf = stage.buffer;
        let rb_buf = readback.buffer;
        let rb_mem = readback.memory;
        g.stage = Some(stage);
        g.src_dev = Some(src_dev);
        g.dst_dev = Some(dst_dev);
        g.readback = Some(readback);

        let pool_size = VkDescriptorPoolSize {
            ty: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            descriptor_count: 2,
        };
        let res = unsafe {
            create_dp(
                self.device,
                &VkDescriptorPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: 0,
                    max_sets: 1,
                    pool_size_count: 1,
                    p_pool_sizes: &pool_size,
                },
                null(),
                &mut g.desc_pool,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateDescriptorPool: {res}")));
        }
        let mut desc_set: VkDescriptorSet = 0;
        let res = unsafe {
            alloc_ds(
                self.device,
                &VkDescriptorSetAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
                    p_next: null(),
                    descriptor_pool: g.desc_pool,
                    descriptor_set_count: 1,
                    p_set_layouts: &g.dsl,
                },
                &mut desc_set,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkAllocateDescriptorSets: {res}")));
        }
        let src_info = VkDescriptorBufferInfo {
            buffer: src_buf,
            offset: 0,
            range: byte_len,
        };
        let dst_info = VkDescriptorBufferInfo {
            buffer: dst_buf,
            offset: 0,
            range: byte_len,
        };
        let writes = [
            VkWriteDescriptorSet {
                s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                p_next: null(),
                dst_set: desc_set,
                dst_binding: 0,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(),
                p_buffer_info: &src_info,
                p_texel_buffer_view: null(),
            },
            VkWriteDescriptorSet {
                s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                p_next: null(),
                dst_set: desc_set,
                dst_binding: 1,
                dst_array_element: 0,
                descriptor_count: 1,
                descriptor_type: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                p_image_info: null(),
                p_buffer_info: &dst_info,
                p_texel_buffer_view: null(),
            },
        ];
        unsafe { update_ds(self.device, 2, writes.as_ptr(), 0, null()) };

        g.sem = self.create_timeline_semaphore(0)?;
        let res = unsafe {
            (self.fns.create_pool)(
                self.device,
                &VkCommandPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                    queue_family_index: self.dma_family,
                },
                null(),
                &mut g.dma_pool,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateCommandPool(DMA): {res}")));
        }
        let res = unsafe {
            (self.fns.create_pool)(
                self.device,
                &VkCommandPoolCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
                    p_next: null(),
                    flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
                    queue_family_index: self.compute_family,
                },
                null(),
                &mut g.cmp_pool,
            )
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateCommandPool(CMP): {res}")));
        }

        let mut dma_cmds: [VkCommandBuffer; 2] = [null_mut(); 2];
        let mut cmp_cmd: VkCommandBuffer = null_mut();
        unsafe {
            (self.fns.alloc_cmds)(
                self.device,
                &VkCommandBufferAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                    p_next: null(),
                    command_pool: g.dma_pool,
                    level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                    command_buffer_count: 2,
                },
                dma_cmds.as_mut_ptr(),
            );
            (self.fns.alloc_cmds)(
                self.device,
                &VkCommandBufferAllocateInfo {
                    s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                    p_next: null(),
                    command_pool: g.cmp_pool,
                    level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                    command_buffer_count: 1,
                },
                &mut cmp_cmd,
            );
        }

        let begin_ci = VkCommandBufferBeginInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            p_next: null(),
            flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
            p_inheritance_info: null(),
        };
        let copy_region = VkBufferCopy {
            src_offset: 0,
            dst_offset: 0,
            size: byte_len,
        };
        let dims = [width, height];
        let gx = width.div_ceil(8);
        let gy = height.div_ceil(8);

        let t0 = Instant::now();
        // Stage 1 (DMA queue): HostStaging -> LocalVram src_dev, signal timeline = 1
        let sig1 = 1u64;
        let tl1 = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 0,
            p_wait_semaphore_values: null(),
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig1,
        };
        let si1 = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: (&raw const tl1).cast(),
            wait_semaphore_count: 0,
            p_wait_semaphores: null(),
            p_wait_dst_stage_mask: null(),
            command_buffer_count: 1,
            p_command_buffers: &dma_cmds[0],
            signal_semaphore_count: 1,
            p_signal_semaphores: &g.sem,
        };
        unsafe {
            (self.fns.begin_cmd)(dma_cmds[0], &begin_ci);
            (self.fns.cmd_copy)(dma_cmds[0], stage_buf, src_buf, 1, &copy_region);
            (self.fns.end_cmd)(dma_cmds[0]);
            let s1 = (self.fns.queue_submit)(self.dma_queue, 1, &si1, 0);
            if s1 != VK_SUCCESS {
                return Err(HalError::Backend(format!("vkQueueSubmit(DMA upload): {s1}")));
            }
        }

        // Stage 2 (Compute queue): wait 1, run SPIR-V detile src_dev -> dst_dev, signal 2
        let wait1 = 1u64;
        let sig2 = 2u64;
        let wait_stage_cmp = 0x0000_0800u32; // VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
        let tl2 = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 1,
            p_wait_semaphore_values: &wait1,
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig2,
        };
        let si2 = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: (&raw const tl2).cast(),
            wait_semaphore_count: 1,
            p_wait_semaphores: &g.sem,
            p_wait_dst_stage_mask: &wait_stage_cmp,
            command_buffer_count: 1,
            p_command_buffers: &cmp_cmd,
            signal_semaphore_count: 1,
            p_signal_semaphores: &g.sem,
        };
        unsafe {
            (self.fns.begin_cmd)(cmp_cmd, &begin_ci);
            bind_pipe(cmp_cmd, VK_PIPELINE_BIND_POINT_COMPUTE, g.pipeline);
            bind_ds(
                cmp_cmd,
                VK_PIPELINE_BIND_POINT_COMPUTE,
                g.pipe_layout,
                0,
                1,
                &desc_set,
                0,
                null(),
            );
            push_const(
                cmp_cmd,
                g.pipe_layout,
                VK_SHADER_STAGE_COMPUTE_BIT,
                0,
                8,
                dims.as_ptr().cast(),
            );
            dispatch(cmp_cmd, gx, gy, 1);
            (self.fns.end_cmd)(cmp_cmd);
            let s2 = (self.fns.queue_submit)(self.compute_queue, 1, &si2, 0);
            if s2 != VK_SUCCESS {
                let _ = self.wait_timeline_semaphore(g.sem, sig1, 5_000_000_000);
                return Err(HalError::Backend(format!("vkQueueSubmit(Compute detile): {s2}")));
            }
        }

        // Stage 3 (DMA queue): wait 2, copy dst_dev -> HostReadback, signal 3
        let wait2 = 2u64;
        let sig3 = 3u64;
        let wait_stage_xfer = 0x0000_1000u32; // VK_PIPELINE_STAGE_TRANSFER_BIT
        let tl3 = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: null(),
            wait_semaphore_value_count: 1,
            p_wait_semaphore_values: &wait2,
            signal_semaphore_value_count: 1,
            p_signal_semaphore_values: &sig3,
        };
        let si3 = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: (&raw const tl3).cast(),
            wait_semaphore_count: 1,
            p_wait_semaphores: &g.sem,
            p_wait_dst_stage_mask: &wait_stage_xfer,
            command_buffer_count: 1,
            p_command_buffers: &dma_cmds[1],
            signal_semaphore_count: 1,
            p_signal_semaphores: &g.sem,
        };
        unsafe {
            (self.fns.begin_cmd)(dma_cmds[1], &begin_ci);
            (self.fns.cmd_copy)(dma_cmds[1], dst_buf, rb_buf, 1, &copy_region);
            (self.fns.end_cmd)(dma_cmds[1]);
            let s3 = (self.fns.queue_submit)(self.dma_queue, 1, &si3, 0);
            if s3 != VK_SUCCESS {
                let _ = self.wait_timeline_semaphore(g.sem, sig2, 5_000_000_000);
                return Err(HalError::Backend(format!("vkQueueSubmit(DMA readback): {s3}")));
            }
        }

        // Concurrent sparse tile promote + sync2 validation while GPU queues execute the detile chain.
        let sparse_rep = self.verify_async_sparse_tile_promotion_with_sync2(2048, 2048, 12)?;

        self.wait_timeline_semaphore(g.sem, sig3, 5_000_000_000)?;
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let mut rb_ptr: *mut c_void = null_mut();
        let mut actual = vec![0u32; expected_linear.len()];
        unsafe {
            (self.fns.map_mem)(self.device, rb_mem, 0, byte_len, 0, &mut rb_ptr);
            std::ptr::copy_nonoverlapping(
                rb_ptr.cast::<u8>(),
                actual.as_mut_ptr().cast::<u8>(),
                byte_len as usize,
            );
            (self.fns.unmap_mem)(self.device, rb_mem);
        }
        let verified_exact = actual == expected_linear;

        Ok(Async3QueueReport {
            width,
            height,
            dedicated_dma_queue: self.dedicated_dma_queue(),
            dedicated_compute_queue: self.dedicated_compute_queue(),
            dedicated_sparse_queue: sparse_rep.dedicated_sparse_queue,
            used_sync2: sparse_rep.used_sync2_barrier,
            sparse_vram_saved_pct: sparse_rep.vram_saved_pct,
            total_ms,
            verified_exact,
        })
    }
}
