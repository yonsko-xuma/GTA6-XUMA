//! XUMA Vulkan 1.4 3D PBR Rasterizer (`xuma-backend-vulkan/src/raster3d.rs`).
//!
//! Real GPU 3D rendering matching `D3D12Raster3D` 1:1:
//! - Self-contained SPIR-V 1.3 PBR Vertex + Fragment shaders (`spirv_gfx.rs`)
//! - `VkRenderPass` (Color + `VK_FORMAT_D32_SFLOAT` Depth) + `VkFramebuffer` per swapchain image
//! - Negative viewport height (`-height`) for exact 1:1 clip-space Y orientation with D3D12
//! - 256x256 9-mip Albedo Texture + 256x256 9-mip Normal Map Texture (`vkCmdCopyBufferToImage`)
//! - `VkSampler` (linear/mipmap/repeat) + `UNIFORM_BUFFER_DYNAMIC` per-draw offset
//! - Opaque `VkPipeline` + Alpha-Blended Transparent `VkPipeline`
//! - Optional GPU backbuffer readback into [`RgbaImage`] for real PSNR/SSIM parity testing.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use xuma_hal::{
    BackendKind, Camera, FramePresentReport, HalError, MemoryBudgetInfo, SwapchainDesc, Vertex,
    WindowHandle,
};
use xuma_render::RgbaImage;
use xuma_render::scene::{
    DrawUniforms, ParityScene, mat4_look_at_lh, mat4_mul, mat4_perspective_lh_zo, mat4_trs_y,
};

use crate::spirv_gfx::{emit_pbr_fs_spirv, emit_pbr_vs_spirv};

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
type VkBuffer = u64;
type VkDeviceMemory = u64;
type VkSampler = u64;
type VkRenderPass = u64;
type VkFramebuffer = u64;
type VkShaderModule = u64;
type VkDescriptorSetLayout = u64;
type VkPipelineLayout = u64;
type VkPipeline = u64;
type VkDescriptorPool = u64;
type VkDescriptorSet = u64;
type VkSemaphore = u64;
type VkFence = u64;
type VkCommandPool = u64;
type PfnVoid = unsafe extern "system" fn();

const VK_SUCCESS: VkResult = 0;
const VK_SUBOPTIMAL_KHR: VkResult = 1000001003;
const VK_ERROR_OUT_OF_DATE_KHR: VkResult = -1000001004;

const MAX_FRAMES: usize = 2;
const MAX_DRAWS: usize = 16;

// VkStructureType constants
const ST_APP_INFO: u32 = 0;
const ST_INST_CI: u32 = 1;
const ST_DEV_Q_CI: u32 = 2;
const ST_DEV_CI: u32 = 3;
const ST_SUBMIT: u32 = 4;
const ST_MEM_ALLOC: u32 = 5;
const ST_FENCE_CI: u32 = 8;
const ST_SEM_CI: u32 = 9;
const ST_BUF_CI: u32 = 12;
const ST_IMG_CI: u32 = 14;
const ST_VIEW_CI: u32 = 15;
const ST_SHADER_CI: u32 = 16;
const ST_STAGE_CI: u32 = 18;
const ST_VTX_IN_CI: u32 = 19;
const ST_IA_CI: u32 = 20;
const ST_VP_CI: u32 = 22;
const ST_RAST_CI: u32 = 23;
const ST_MS_CI: u32 = 24;
const ST_DS_CI: u32 = 25;
const ST_BLEND_CI: u32 = 26;
const ST_DYN_CI: u32 = 27;
const ST_GFX_PIPE_CI: u32 = 28;
const ST_PIPE_LAYOUT_CI: u32 = 30;
const ST_SAMPLER_CI: u32 = 31;
const ST_DSL_CI: u32 = 32;
const ST_DPOOL_CI: u32 = 33;
const ST_DSET_AI: u32 = 34;
const ST_WRITE_DS: u32 = 35;
const ST_FB_CI: u32 = 37;
const ST_RP_CI: u32 = 38;
const ST_CPOOL_CI: u32 = 39;
const ST_CMD_AI: u32 = 40;
const ST_CMD_BI: u32 = 42;
const ST_RP_BI: u32 = 43;
const ST_IMG_BARRIER: u32 = 45;
const ST_SC_CI: u32 = 1000001000;
const ST_PRESENT: u32 = 1000001001;
const ST_WIN32_SURF: u32 = 1000009000;
const ST_MEM_PROPS2: u32 = 1000059006;
const ST_MEM_BUDGET: u32 = 1000237000;

const FMT_RGBA8: u32 = 37;
const FMT_BGRA8: u32 = 44;
const FMT_D32F: u32 = 126;

#[repr(C)]
struct VkAppInfo { s_type: u32, p_next: *const c_void, app: *const c_char, app_v: u32, eng: *const c_char, eng_v: u32, api: u32 }
#[repr(C)]
struct VkInstCI { s_type: u32, p_next: *const c_void, flags: u32, app: *const VkAppInfo, lc: u32, ln: *const *const c_char, ec: u32, en: *const *const c_char }
#[repr(C)]
struct VkWin32SurfCI { s_type: u32, p_next: *const c_void, flags: u32, hinst: *mut c_void, hwnd: *mut c_void }
#[repr(C)]
struct VkPhysProps { api: u32, drv: u32, vid: u32, did: u32, ty: u32, name: [c_char; 256], uuid: [u8; 16], _r: [u8; 1024] }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkExt2D { w: u32, h: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkExt3D { w: u32, h: u32, d: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkOff2D { x: i32, y: i32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkOff3D { x: i32, y: i32, z: i32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkRect2D { off: VkOff2D, ext: VkExt2D }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkViewport { x: f32, y: f32, w: f32, h: f32, min_d: f32, max_d: f32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkQProps { flags: u32, count: u32, ts: u32, gran: VkExt3D }
#[repr(C)]
struct VkSurfCaps { min_c: u32, max_c: u32, cur: VkExt2D, min_e: VkExt2D, max_e: VkExt2D, layers: u32, st: u32, ct: u32, ca: u32, usage: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkSurfFmt { fmt: u32, cs: u32 }
#[repr(C)]
struct VkDevQCI { s_type: u32, p_next: *const c_void, flags: u32, fam: u32, count: u32, prio: *const f32 }
#[repr(C)]
struct VkDevCI { s_type: u32, p_next: *const c_void, flags: u32, qc: u32, qi: *const VkDevQCI, lc: u32, ln: *const *const c_char, ec: u32, en: *const *const c_char, feat: *const c_void }
#[repr(C)]
struct VkSwapCI { s_type: u32, p_next: *const c_void, flags: u32, surf: VkSurfaceKHR, min_c: u32, fmt: u32, cs: u32, ext: VkExt2D, layers: u32, usage: u32, sm: u32, qfc: u32, qfi: *const u32, pt: u32, ca: u32, pm: u32, clip: u32, old: VkSwapchainKHR }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkSubRange { aspect: u32, base_mip: u32, mips: u32, base_layer: u32, layers: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkSubLayers { aspect: u32, mip: u32, base_layer: u32, layers: u32 }
#[repr(C)]
struct VkViewCI { s_type: u32, p_next: *const c_void, flags: u32, img: VkImage, ty: u32, fmt: u32, comp: [u32; 4], range: VkSubRange }
#[repr(C)]
struct VkImgCI { s_type: u32, p_next: *const c_void, flags: u32, ty: u32, fmt: u32, ext: VkExt3D, mips: u32, layers: u32, samp: u32, til: u32, usage: u32, sm: u32, qfc: u32, qfi: *const u32, layout: u32 }
#[repr(C)]
struct VkBufCI { s_type: u32, p_next: *const c_void, flags: u32, size: u64, usage: u32, sm: u32, qfc: u32, qfi: *const u32 }
#[repr(C)]
struct VkMemReqs { size: u64, align: u64, bits: u32, _p: u32 }
#[repr(C)]
struct VkMemAlloc { s_type: u32, p_next: *const c_void, size: u64, idx: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkMemType { flags: u32, heap: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkMemHeap { size: u64, flags: u32, _p: u32 }
#[repr(C)]
struct VkMemProps { tc: u32, types: [VkMemType; 32], hc: u32, heaps: [VkMemHeap; 16] }
#[repr(C)]
struct VkMemBudget { s_type: u32, p_next: *mut c_void, budget: [u64; 16], usage: [u64; 16] }
#[repr(C)]
struct VkMemProps2 { s_type: u32, p_next: *mut c_void, props: VkMemProps }
#[repr(C)]
struct VkBufImgCopy { buf_off: u64, row_len: u32, img_h: u32, sub: VkSubLayers, off: VkOff3D, ext: VkExt3D }
#[repr(C)]
struct VkImgBarrier { s_type: u32, p_next: *const c_void, sa: u32, da: u32, ol: u32, nl: u32, sq: u32, dq: u32, img: VkImage, range: VkSubRange }
#[repr(C)]
struct VkSamplerCI { s_type: u32, p_next: *const c_void, flags: u32, mag: u32, min: u32, mip: u32, au: u32, av: u32, aw: u32, bias: f32, aniso_en: u32, max_aniso: f32, cmp_en: u32, cmp_op: u32, min_lod: f32, max_lod: f32, border: u32, unnorm: u32 }
#[repr(C)]
struct VkAttachDesc { flags: u32, fmt: u32, samp: u32, load: u32, store: u32, sload: u32, sstore: u32, init_l: u32, final_l: u32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct VkAttachRef { att: u32, layout: u32 }
#[repr(C)]
struct VkSubpassDesc { flags: u32, bp: u32, ic: u32, ir: *const VkAttachRef, cc: u32, cr: *const VkAttachRef, rr: *const VkAttachRef, dr: *const VkAttachRef, pc: u32, pa: *const u32 }
#[repr(C)]
struct VkSubpassDep { src: u32, dst: u32, ss: u32, ds: u32, sa: u32, da: u32, df: u32 }
#[repr(C)]
struct VkRenderPassCI { s_type: u32, p_next: *const c_void, flags: u32, ac: u32, ad: *const VkAttachDesc, sc: u32, sd: *const VkSubpassDesc, dc: u32, dd: *const VkSubpassDep }
#[repr(C)]
struct VkFbCI { s_type: u32, p_next: *const c_void, flags: u32, rp: VkRenderPass, ac: u32, atts: *const VkImageView, w: u32, h: u32, layers: u32 }
#[repr(C)]
struct VkShaderCI { s_type: u32, p_next: *const c_void, flags: u32, size: usize, code: *const u32 }
#[repr(C)]
struct VkDslBind { binding: u32, ty: u32, count: u32, stages: u32, imm: *const u64 }
#[repr(C)]
struct VkDslCI { s_type: u32, p_next: *const c_void, flags: u32, bc: u32, bindings: *const VkDslBind }
#[repr(C)]
struct VkPipeLayoutCI { s_type: u32, p_next: *const c_void, flags: u32, sc: u32, sl: *const VkDescriptorSetLayout, pc: u32, pr: *const c_void }
#[repr(C)]
struct VkStageCI { s_type: u32, p_next: *const c_void, flags: u32, stage: u32, module: VkShaderModule, name: *const c_char, spec: *const c_void }
#[repr(C)]
struct VkVtxBind { binding: u32, stride: u32, rate: u32 }
#[repr(C)]
struct VkVtxAttr { loc: u32, binding: u32, fmt: u32, off: u32 }
#[repr(C)]
struct VkVtxInputCI { s_type: u32, p_next: *const c_void, flags: u32, bc: u32, b: *const VkVtxBind, ac: u32, a: *const VkVtxAttr }
#[repr(C)]
struct VkIaCI { s_type: u32, p_next: *const c_void, flags: u32, topo: u32, restart: u32 }
#[repr(C)]
struct VkVpCI { s_type: u32, p_next: *const c_void, flags: u32, vc: u32, vp: *const VkViewport, sc: u32, sr: *const VkRect2D }
#[repr(C)]
struct VkRastCI { s_type: u32, p_next: *const c_void, flags: u32, clamp: u32, disc: u32, poly: u32, cull: u32, front: u32, bias_en: u32, bias_c: f32, bias_cl: f32, bias_s: f32, line_w: f32 }
#[repr(C)]
struct VkMsCI { s_type: u32, p_next: *const c_void, flags: u32, samp: u32, ss_en: u32, min_ss: f32, mask: *const u32, a2c: u32, a2o: u32 }
#[repr(C)]
struct VkDsCI { s_type: u32, p_next: *const c_void, flags: u32, d_test: u32, d_write: u32, d_op: u32, db_test: u32, s_test: u32, front: [u32; 7], back: [u32; 7], min_b: f32, max_b: f32 }
#[repr(C)]
struct VkBlendAtt { blend_en: u32, src_c: u32, dst_c: u32, op_c: u32, src_a: u32, dst_a: u32, op_a: u32, mask: u32 }
#[repr(C)]
struct VkBlendCI { s_type: u32, p_next: *const c_void, flags: u32, logic_en: u32, logic_op: u32, ac: u32, atts: *const VkBlendAtt, consts: [f32; 4] }
#[repr(C)]
struct VkDynCI { s_type: u32, p_next: *const c_void, flags: u32, dc: u32, states: *const u32 }
#[repr(C)]
struct VkGfxPipeCI { s_type: u32, p_next: *const c_void, flags: u32, sc: u32, stages: *const VkStageCI, vi: *const VkVtxInputCI, ia: *const VkIaCI, tess: *const c_void, vp: *const VkVpCI, rast: *const VkRastCI, ms: *const VkMsCI, ds: *const VkDsCI, blend: *const VkBlendCI, dyn_s: *const VkDynCI, layout: VkPipelineLayout, rp: VkRenderPass, subpass: u32, base_p: VkPipeline, base_i: i32 }
#[repr(C)]
struct VkDPoolSize { ty: u32, count: u32 }
#[repr(C)]
struct VkDPoolCI { s_type: u32, p_next: *const c_void, flags: u32, max_sets: u32, pc: u32, ps: *const VkDPoolSize }
#[repr(C)]
struct VkDSetAI { s_type: u32, p_next: *const c_void, pool: VkDescriptorPool, count: u32, layouts: *const VkDescriptorSetLayout }
#[repr(C)]
struct VkDescBufInfo { buf: VkBuffer, off: u64, range: u64 }
#[repr(C)]
struct VkDescImgInfo { sampler: VkSampler, view: VkImageView, layout: u32 }
#[repr(C)]
struct VkWriteDS { s_type: u32, p_next: *const c_void, set: VkDescriptorSet, binding: u32, elem: u32, count: u32, ty: u32, img: *const VkDescImgInfo, buf: *const VkDescBufInfo, tbv: *const u64 }
#[repr(C)]
struct VkSemCI { s_type: u32, p_next: *const c_void, flags: u32 }
#[repr(C)]
struct VkFenceCI { s_type: u32, p_next: *const c_void, flags: u32 }
#[repr(C)]
struct VkCPoolCI { s_type: u32, p_next: *const c_void, flags: u32, fam: u32 }
#[repr(C)]
struct VkCmdAI { s_type: u32, p_next: *const c_void, pool: VkCommandPool, level: u32, count: u32 }
#[repr(C)]
struct VkCmdBI { s_type: u32, p_next: *const c_void, flags: u32, inh: *const c_void }
#[repr(C)]
#[derive(Clone, Copy)]
union VkClearVal { color: [f32; 4], depth: [f32; 2] }
#[repr(C)]
struct VkRpBI { s_type: u32, p_next: *const c_void, rp: VkRenderPass, fb: VkFramebuffer, area: VkRect2D, cc: u32, cv: *const VkClearVal }
#[repr(C)]
struct VkSubmit { s_type: u32, p_next: *const c_void, wc: u32, ws: *const VkSemaphore, wsm: *const u32, cc: u32, cb: *const VkCommandBuffer, sc: u32, ss: *const VkSemaphore }
#[repr(C)]
struct VkPresent { s_type: u32, p_next: *const c_void, wc: u32, ws: *const VkSemaphore, scc: u32, scs: *const VkSwapchainKHR, ii: *const u32, res: *mut VkResult }

type PfnGipa = unsafe extern "system" fn(VkInstance, *const c_char) -> Option<PfnVoid>;
type PfnGdpa = unsafe extern "system" fn(VkDevice, *const c_char) -> Option<PfnVoid>;

unsafe fn li<T>(g: PfnGipa, i: VkInstance, n: &'static CStr) -> Result<T, HalError> {
    let f = unsafe { g(i, n.as_ptr()) }.ok_or_else(|| HalError::Backend(format!("vk missing {:?}", n)))?;
    Ok(unsafe { std::mem::transmute_copy(&f) })
}
unsafe fn ld<T>(g: PfnGdpa, d: VkDevice, n: &'static CStr) -> Result<T, HalError> {
    let f = unsafe { g(d, n.as_ptr()) }.ok_or_else(|| HalError::Backend(format!("vk dev missing {:?}", n)))?;
    Ok(unsafe { std::mem::transmute_copy(&f) })
}

struct VkMesh {
    vb: VkBuffer,
    vb_mem: VkDeviceMemory,
    ib: VkBuffer,
    ib_mem: VkDeviceMemory,
    index_count: u32,
}

struct VkTex {
    img: VkImage,
    mem: VkDeviceMemory,
    view: VkImageView,
}

struct RFns {
    destroy_inst: unsafe extern "system" fn(VkInstance, *const c_void),
    destroy_surf: unsafe extern "system" fn(VkInstance, VkSurfaceKHR, *const c_void),
    get_caps: unsafe extern "system" fn(VkPhysicalDevice, VkSurfaceKHR, *mut VkSurfCaps) -> VkResult,
    get_fmts: unsafe extern "system" fn(VkPhysicalDevice, VkSurfaceKHR, *mut u32, *mut VkSurfFmt) -> VkResult,
    get_mem2: Option<unsafe extern "system" fn(VkPhysicalDevice, *mut VkMemProps2)>,
    destroy_dev: unsafe extern "system" fn(VkDevice, *const c_void),
    wait_idle: unsafe extern "system" fn(VkDevice) -> VkResult,
    create_sc: unsafe extern "system" fn(VkDevice, *const VkSwapCI, *const c_void, *mut VkSwapchainKHR) -> VkResult,
    destroy_sc: unsafe extern "system" fn(VkDevice, VkSwapchainKHR, *const c_void),
    get_sc_imgs: unsafe extern "system" fn(VkDevice, VkSwapchainKHR, *mut u32, *mut VkImage) -> VkResult,
    create_img: unsafe extern "system" fn(VkDevice, *const VkImgCI, *const c_void, *mut VkImage) -> VkResult,
    destroy_img: unsafe extern "system" fn(VkDevice, VkImage, *const c_void),
    get_img_reqs: unsafe extern "system" fn(VkDevice, VkImage, *mut VkMemReqs),
    bind_img_mem: unsafe extern "system" fn(VkDevice, VkImage, VkDeviceMemory, u64) -> VkResult,
    create_view: unsafe extern "system" fn(VkDevice, *const VkViewCI, *const c_void, *mut VkImageView) -> VkResult,
    destroy_view: unsafe extern "system" fn(VkDevice, VkImageView, *const c_void),
    create_buf: unsafe extern "system" fn(VkDevice, *const VkBufCI, *const c_void, *mut VkBuffer) -> VkResult,
    destroy_buf: unsafe extern "system" fn(VkDevice, VkBuffer, *const c_void),
    get_buf_reqs: unsafe extern "system" fn(VkDevice, VkBuffer, *mut VkMemReqs),
    alloc_mem: unsafe extern "system" fn(VkDevice, *const VkMemAlloc, *const c_void, *mut VkDeviceMemory) -> VkResult,
    free_mem: unsafe extern "system" fn(VkDevice, VkDeviceMemory, *const c_void),
    bind_buf_mem: unsafe extern "system" fn(VkDevice, VkBuffer, VkDeviceMemory, u64) -> VkResult,
    map_mem: unsafe extern "system" fn(VkDevice, VkDeviceMemory, u64, u64, u32, *mut *mut c_void) -> VkResult,
    unmap_mem: unsafe extern "system" fn(VkDevice, VkDeviceMemory),
    create_sampler: unsafe extern "system" fn(VkDevice, *const VkSamplerCI, *const c_void, *mut VkSampler) -> VkResult,
    destroy_sampler: unsafe extern "system" fn(VkDevice, VkSampler, *const c_void),
    create_rp: unsafe extern "system" fn(VkDevice, *const VkRenderPassCI, *const c_void, *mut VkRenderPass) -> VkResult,
    destroy_rp: unsafe extern "system" fn(VkDevice, VkRenderPass, *const c_void),
    create_fb: unsafe extern "system" fn(VkDevice, *const VkFbCI, *const c_void, *mut VkFramebuffer) -> VkResult,
    destroy_fb: unsafe extern "system" fn(VkDevice, VkFramebuffer, *const c_void),
    create_shader: unsafe extern "system" fn(VkDevice, *const VkShaderCI, *const c_void, *mut VkShaderModule) -> VkResult,
    destroy_shader: unsafe extern "system" fn(VkDevice, VkShaderModule, *const c_void),
    create_dsl: unsafe extern "system" fn(VkDevice, *const VkDslCI, *const c_void, *mut VkDescriptorSetLayout) -> VkResult,
    destroy_dsl: unsafe extern "system" fn(VkDevice, VkDescriptorSetLayout, *const c_void),
    create_pl: unsafe extern "system" fn(VkDevice, *const VkPipeLayoutCI, *const c_void, *mut VkPipelineLayout) -> VkResult,
    destroy_pl: unsafe extern "system" fn(VkDevice, VkPipelineLayout, *const c_void),
    create_gfx_pipes: unsafe extern "system" fn(VkDevice, u64, u32, *const VkGfxPipeCI, *const c_void, *mut VkPipeline) -> VkResult,
    destroy_pipe: unsafe extern "system" fn(VkDevice, VkPipeline, *const c_void),
    create_dpool: unsafe extern "system" fn(VkDevice, *const VkDPoolCI, *const c_void, *mut VkDescriptorPool) -> VkResult,
    destroy_dpool: unsafe extern "system" fn(VkDevice, VkDescriptorPool, *const c_void),
    alloc_dsets: unsafe extern "system" fn(VkDevice, *const VkDSetAI, *mut VkDescriptorSet) -> VkResult,
    update_dsets: unsafe extern "system" fn(VkDevice, u32, *const VkWriteDS, u32, *const c_void),
    create_sem: unsafe extern "system" fn(VkDevice, *const VkSemCI, *const c_void, *mut VkSemaphore) -> VkResult,
    destroy_sem: unsafe extern "system" fn(VkDevice, VkSemaphore, *const c_void),
    create_fence: unsafe extern "system" fn(VkDevice, *const VkFenceCI, *const c_void, *mut VkFence) -> VkResult,
    destroy_fence: unsafe extern "system" fn(VkDevice, VkFence, *const c_void),
    wait_fences: unsafe extern "system" fn(VkDevice, u32, *const VkFence, u32, u64) -> VkResult,
    reset_fences: unsafe extern "system" fn(VkDevice, u32, *const VkFence) -> VkResult,
    create_pool: unsafe extern "system" fn(VkDevice, *const VkCPoolCI, *const c_void, *mut VkCommandPool) -> VkResult,
    destroy_pool: unsafe extern "system" fn(VkDevice, VkCommandPool, *const c_void),
    alloc_cmds: unsafe extern "system" fn(VkDevice, *const VkCmdAI, *mut VkCommandBuffer) -> VkResult,
    reset_cmd: unsafe extern "system" fn(VkCommandBuffer, u32) -> VkResult,
    begin_cmd: unsafe extern "system" fn(VkCommandBuffer, *const VkCmdBI) -> VkResult,
    end_cmd: unsafe extern "system" fn(VkCommandBuffer) -> VkResult,
    cmd_barrier: unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32, u32, *const c_void, u32, *const c_void, u32, *const VkImgBarrier),
    cmd_copy_b2i: unsafe extern "system" fn(VkCommandBuffer, VkBuffer, VkImage, u32, u32, *const VkBufImgCopy),
    cmd_copy_i2b: unsafe extern "system" fn(VkCommandBuffer, VkImage, u32, VkBuffer, u32, *const VkBufImgCopy),
    cmd_begin_rp: unsafe extern "system" fn(VkCommandBuffer, *const VkRpBI, u32),
    cmd_end_rp: unsafe extern "system" fn(VkCommandBuffer),
    cmd_bind_pipe: unsafe extern "system" fn(VkCommandBuffer, u32, VkPipeline),
    cmd_set_vp: unsafe extern "system" fn(VkCommandBuffer, u32, u32, *const VkViewport),
    cmd_set_sc: unsafe extern "system" fn(VkCommandBuffer, u32, u32, *const VkRect2D),
    cmd_bind_ds: unsafe extern "system" fn(VkCommandBuffer, u32, VkPipelineLayout, u32, u32, *const VkDescriptorSet, u32, *const u32),
    cmd_bind_vb: unsafe extern "system" fn(VkCommandBuffer, u32, u32, *const VkBuffer, *const u64),
    cmd_bind_ib: unsafe extern "system" fn(VkCommandBuffer, VkBuffer, u64, u32),
    cmd_draw_idx: unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32, i32, u32),
    queue_submit: unsafe extern "system" fn(VkQueue, u32, *const VkSubmit, VkFence) -> VkResult,
    acquire: unsafe extern "system" fn(VkDevice, VkSwapchainKHR, u64, VkSemaphore, VkFence, *mut u32) -> VkResult,
    present: unsafe extern "system" fn(VkQueue, *const VkPresent) -> VkResult,
}

pub struct VulkanRaster3D {
    lib: *mut c_void,
    instance: VkInstance,
    surface: VkSurfaceKHR,
    phys: VkPhysicalDevice,
    device: VkDevice,
    queue: VkQueue,
    mem_props: VkMemProps,
    fns: RFns,
    sc_format: u32,
    swapchain: VkSwapchainKHR,
    sc_images: Vec<VkImage>,
    sc_views: Vec<VkImageView>,
    depth: VkTex,
    render_pass: VkRenderPass,
    fbs: Vec<VkFramebuffer>,
    dsl: VkDescriptorSetLayout,
    pipe_layout: VkPipelineLayout,
    opaque_pipe: VkPipeline,
    blend_pipe: VkPipeline,
    sampler: VkSampler,
    albedo: VkTex,
    normal: VkTex,
    meshes: Vec<VkMesh>,
    ubo_buf: VkBuffer,
    ubo_mem: VkDeviceMemory,
    ubo_ptr: *mut u8,
    dpool: VkDescriptorPool,
    dset: VkDescriptorSet,
    cmd_pool: VkCommandPool,
    cmds: [VkCommandBuffer; MAX_FRAMES],
    img_avail: [VkSemaphore; MAX_FRAMES],
    render_done: [VkSemaphore; MAX_FRAMES],
    in_flight: [VkFence; MAX_FRAMES],
    gpu_name: String,
    width: u32,
    height: u32,
    vsync: bool,
    slot: usize,
    frame_index: u64,
    pub upload_ms: f64,
}

impl VulkanRaster3D {
    pub fn new(window: WindowHandle, desc: SwapchainDesc, scene: &ParityScene) -> Result<Self, HalError> {
        let t_up = Instant::now();
        let dll: Vec<u16> = "vulkan-1.dll\0".encode_utf16().collect();
        let lib = unsafe { LoadLibraryW(dll.as_ptr()) };
        if lib.is_null() {
            return Err(HalError::BackendUnavailable(BackendKind::Vulkan));
        }
        let raw = unsafe { GetProcAddress(lib, c"vkGetInstanceProcAddr".as_ptr().cast()) }
            .ok_or(HalError::BackendUnavailable(BackendKind::Vulkan))?;
        let gipa: PfnGipa = unsafe { std::mem::transmute(raw) };

        let create_inst: unsafe extern "system" fn(*const VkInstCI, *const c_void, *mut VkInstance) -> VkResult =
            unsafe { li(gipa, null_mut(), c"vkCreateInstance") }?;
        let app = VkAppInfo {
            s_type: ST_APP_INFO, p_next: null(),
            app: c"xuma-parity-demo".as_ptr(), app_v: 1,
            eng: c"XUMA ENGINE".as_ptr(), eng_v: 1,
            api: (1 << 22) | (3 << 12),
        };
        let iexts = [c"VK_KHR_surface".as_ptr(), c"VK_KHR_win32_surface".as_ptr()];
        let mut instance: VkInstance = null_mut();
        if unsafe { create_inst(&VkInstCI { s_type: ST_INST_CI, p_next: null(), flags: 0, app: &app, lc: 0, ln: null(), ec: 2, en: iexts.as_ptr() }, null(), &mut instance) } != VK_SUCCESS {
            unsafe { FreeLibrary(lib) };
            return Err(HalError::Backend("vkCreateInstance failed".into()));
        }

        let create_surf: unsafe extern "system" fn(VkInstance, *const VkWin32SurfCI, *const c_void, *mut VkSurfaceKHR) -> VkResult = unsafe { li(gipa, instance, c"vkCreateWin32SurfaceKHR") }?;
        let enum_devs: unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> VkResult = unsafe { li(gipa, instance, c"vkEnumeratePhysicalDevices") }?;
        let get_props: unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysProps) = unsafe { li(gipa, instance, c"vkGetPhysicalDeviceProperties") }?;
        let get_mem: unsafe extern "system" fn(VkPhysicalDevice, *mut VkMemProps) = unsafe { li(gipa, instance, c"vkGetPhysicalDeviceMemoryProperties") }?;
        let get_qs: unsafe extern "system" fn(VkPhysicalDevice, *mut u32, *mut VkQProps) = unsafe { li(gipa, instance, c"vkGetPhysicalDeviceQueueFamilyProperties") }?;
        let get_ssup: unsafe extern "system" fn(VkPhysicalDevice, u32, VkSurfaceKHR, *mut VkBool32) -> VkResult = unsafe { li(gipa, instance, c"vkGetPhysicalDeviceSurfaceSupportKHR") }?;
        let create_dev: unsafe extern "system" fn(VkPhysicalDevice, *const VkDevCI, *const c_void, *mut VkDevice) -> VkResult = unsafe { li(gipa, instance, c"vkCreateDevice") }?;
        let gdpa: PfnGdpa = unsafe { li(gipa, instance, c"vkGetDeviceProcAddr") }?;

        let mut surface: VkSurfaceKHR = 0;
        unsafe {
            create_surf(instance, &VkWin32SurfCI { s_type: ST_WIN32_SURF, p_next: null(), flags: 0, hinst: window.raw_instance as *mut c_void, hwnd: window.raw_window as *mut c_void }, null(), &mut surface);
        }

        let mut dc = 0u32;
        unsafe { enum_devs(instance, &mut dc, null_mut()) };
        let mut devs = vec![null_mut(); dc as usize];
        unsafe { enum_devs(instance, &mut dc, devs.as_mut_ptr()) };

        let mut chosen: Option<(VkPhysicalDevice, u32, String, VkMemProps, bool)> = None;
        for d in devs {
            let mut p: VkPhysProps = unsafe { std::mem::zeroed() };
            let mut m: VkMemProps = unsafe { std::mem::zeroed() };
            unsafe { get_props(d, &mut p); get_mem(d, &mut m); }
            let mut qc = 0u32;
            unsafe { get_qs(d, &mut qc, null_mut()) };
            let mut qs = vec![VkQProps { flags: 0, count: 0, ts: 0, gran: VkExt3D { w: 0, h: 0, d: 0 } }; qc as usize];
            unsafe { get_qs(d, &mut qc, qs.as_mut_ptr()) };
            for (qi, q) in qs.iter().enumerate() {
                if (q.flags & 1) == 0 { continue; }
                let mut sup = 0u32;
                unsafe { get_ssup(d, qi as u32, surface, &mut sup) };
                if sup != 0 {
                    let disc = p.ty == 2;
                    let name = unsafe { CStr::from_ptr(p.name.as_ptr()) }.to_string_lossy().into_owned();
                    if chosen.as_ref().is_none_or(|c| disc && !c.4) {
                        chosen = Some((d, qi as u32, name, m, disc));
                    }
                    break;
                }
            }
        }
        let (phys, qfam, gpu_name, mem_props, _) = chosen.ok_or(HalError::BackendUnavailable(BackendKind::Vulkan))?;

        let prio = 1.0f32;
        let qci = VkDevQCI { s_type: ST_DEV_Q_CI, p_next: null(), flags: 0, fam: qfam, count: 1, prio: &prio };
        let dexts = [c"VK_KHR_swapchain".as_ptr()];
        let mut device: VkDevice = null_mut();
        if unsafe { create_dev(phys, &VkDevCI { s_type: ST_DEV_CI, p_next: null(), flags: 0, qc: 1, qi: &qci, lc: 0, ln: null(), ec: 1, en: dexts.as_ptr(), feat: null() }, null(), &mut device) } != VK_SUCCESS {
            return Err(HalError::Backend("vkCreateDevice(raster3d) failed".into()));
        }
        let get_q: unsafe extern "system" fn(VkDevice, u32, u32, *mut VkQueue) = unsafe { ld(gdpa, device, c"vkGetDeviceQueue") }?;
        let mut queue: VkQueue = null_mut();
        unsafe { get_q(device, qfam, 0, &mut queue) };

        let fns = RFns {
            destroy_inst: unsafe { li(gipa, instance, c"vkDestroyInstance") }?,
            destroy_surf: unsafe { li(gipa, instance, c"vkDestroySurfaceKHR") }?,
            get_caps: unsafe { li(gipa, instance, c"vkGetPhysicalDeviceSurfaceCapabilitiesKHR") }?,
            get_fmts: unsafe { li(gipa, instance, c"vkGetPhysicalDeviceSurfaceFormatsKHR") }?,
            get_mem2: unsafe { gipa(instance, c"vkGetPhysicalDeviceMemoryProperties2".as_ptr()).map(|f| std::mem::transmute(f)) },
            destroy_dev: unsafe { ld(gdpa, device, c"vkDestroyDevice") }?,
            wait_idle: unsafe { ld(gdpa, device, c"vkDeviceWaitIdle") }?,
            create_sc: unsafe { ld(gdpa, device, c"vkCreateSwapchainKHR") }?,
            destroy_sc: unsafe { ld(gdpa, device, c"vkDestroySwapchainKHR") }?,
            get_sc_imgs: unsafe { ld(gdpa, device, c"vkGetSwapchainImagesKHR") }?,
            create_img: unsafe { ld(gdpa, device, c"vkCreateImage") }?,
            destroy_img: unsafe { ld(gdpa, device, c"vkDestroyImage") }?,
            get_img_reqs: unsafe { ld(gdpa, device, c"vkGetImageMemoryRequirements") }?,
            bind_img_mem: unsafe { ld(gdpa, device, c"vkBindImageMemory") }?,
            create_view: unsafe { ld(gdpa, device, c"vkCreateImageView") }?,
            destroy_view: unsafe { ld(gdpa, device, c"vkDestroyImageView") }?,
            create_buf: unsafe { ld(gdpa, device, c"vkCreateBuffer") }?,
            destroy_buf: unsafe { ld(gdpa, device, c"vkDestroyBuffer") }?,
            get_buf_reqs: unsafe { ld(gdpa, device, c"vkGetBufferMemoryRequirements") }?,
            alloc_mem: unsafe { ld(gdpa, device, c"vkAllocateMemory") }?,
            free_mem: unsafe { ld(gdpa, device, c"vkFreeMemory") }?,
            bind_buf_mem: unsafe { ld(gdpa, device, c"vkBindBufferMemory") }?,
            map_mem: unsafe { ld(gdpa, device, c"vkMapMemory") }?,
            unmap_mem: unsafe { ld(gdpa, device, c"vkUnmapMemory") }?,
            create_sampler: unsafe { ld(gdpa, device, c"vkCreateSampler") }?,
            destroy_sampler: unsafe { ld(gdpa, device, c"vkDestroySampler") }?,
            create_rp: unsafe { ld(gdpa, device, c"vkCreateRenderPass") }?,
            destroy_rp: unsafe { ld(gdpa, device, c"vkDestroyRenderPass") }?,
            create_fb: unsafe { ld(gdpa, device, c"vkCreateFramebuffer") }?,
            destroy_fb: unsafe { ld(gdpa, device, c"vkDestroyFramebuffer") }?,
            create_shader: unsafe { ld(gdpa, device, c"vkCreateShaderModule") }?,
            destroy_shader: unsafe { ld(gdpa, device, c"vkDestroyShaderModule") }?,
            create_dsl: unsafe { ld(gdpa, device, c"vkCreateDescriptorSetLayout") }?,
            destroy_dsl: unsafe { ld(gdpa, device, c"vkDestroyDescriptorSetLayout") }?,
            create_pl: unsafe { ld(gdpa, device, c"vkCreatePipelineLayout") }?,
            destroy_pl: unsafe { ld(gdpa, device, c"vkDestroyPipelineLayout") }?,
            create_gfx_pipes: unsafe { ld(gdpa, device, c"vkCreateGraphicsPipelines") }?,
            destroy_pipe: unsafe { ld(gdpa, device, c"vkDestroyPipeline") }?,
            create_dpool: unsafe { ld(gdpa, device, c"vkCreateDescriptorPool") }?,
            destroy_dpool: unsafe { ld(gdpa, device, c"vkDestroyDescriptorPool") }?,
            alloc_dsets: unsafe { ld(gdpa, device, c"vkAllocateDescriptorSets") }?,
            update_dsets: unsafe { ld(gdpa, device, c"vkUpdateDescriptorSets") }?,
            create_sem: unsafe { ld(gdpa, device, c"vkCreateSemaphore") }?,
            destroy_sem: unsafe { ld(gdpa, device, c"vkDestroySemaphore") }?,
            create_fence: unsafe { ld(gdpa, device, c"vkCreateFence") }?,
            destroy_fence: unsafe { ld(gdpa, device, c"vkDestroyFence") }?,
            wait_fences: unsafe { ld(gdpa, device, c"vkWaitForFences") }?,
            reset_fences: unsafe { ld(gdpa, device, c"vkResetFences") }?,
            create_pool: unsafe { ld(gdpa, device, c"vkCreateCommandPool") }?,
            destroy_pool: unsafe { ld(gdpa, device, c"vkDestroyCommandPool") }?,
            alloc_cmds: unsafe { ld(gdpa, device, c"vkAllocateCommandBuffers") }?,
            reset_cmd: unsafe { ld(gdpa, device, c"vkResetCommandBuffer") }?,
            begin_cmd: unsafe { ld(gdpa, device, c"vkBeginCommandBuffer") }?,
            end_cmd: unsafe { ld(gdpa, device, c"vkEndCommandBuffer") }?,
            cmd_barrier: unsafe { ld(gdpa, device, c"vkCmdPipelineBarrier") }?,
            cmd_copy_b2i: unsafe { ld(gdpa, device, c"vkCmdCopyBufferToImage") }?,
            cmd_copy_i2b: unsafe { ld(gdpa, device, c"vkCmdCopyImageToBuffer") }?,
            cmd_begin_rp: unsafe { ld(gdpa, device, c"vkCmdBeginRenderPass") }?,
            cmd_end_rp: unsafe { ld(gdpa, device, c"vkCmdEndRenderPass") }?,
            cmd_bind_pipe: unsafe { ld(gdpa, device, c"vkCmdBindPipeline") }?,
            cmd_set_vp: unsafe { ld(gdpa, device, c"vkCmdSetViewport") }?,
            cmd_set_sc: unsafe { ld(gdpa, device, c"vkCmdSetScissor") }?,
            cmd_bind_ds: unsafe { ld(gdpa, device, c"vkCmdBindDescriptorSets") }?,
            cmd_bind_vb: unsafe { ld(gdpa, device, c"vkCmdBindVertexBuffers") }?,
            cmd_bind_ib: unsafe { ld(gdpa, device, c"vkCmdBindIndexBuffer") }?,
            cmd_draw_idx: unsafe { ld(gdpa, device, c"vkCmdDrawIndexed") }?,
            queue_submit: unsafe { ld(gdpa, device, c"vkQueueSubmit") }?,
            acquire: unsafe { ld(gdpa, device, c"vkAcquireNextImageKHR") }?,
            present: unsafe { ld(gdpa, device, c"vkQueuePresentKHR") }?,
        };

        // Choose surface format (prefer R8G8B8A8_UNORM = 37, fallback B8G8R8A8_UNORM = 44)
        let mut fc = 0u32;
        unsafe { (fns.get_fmts)(phys, surface, &mut fc, null_mut()) };
        let mut fmts = vec![VkSurfFmt { fmt: FMT_BGRA8, cs: 0 }; fc as usize];
        unsafe { (fns.get_fmts)(phys, surface, &mut fc, fmts.as_mut_ptr()) };
        let sc_fmt = fmts
            .iter()
            .find(|f| f.fmt == FMT_RGBA8)
            .or_else(|| fmts.iter().find(|f| f.fmt == FMT_BGRA8))
            .copied()
            .unwrap_or(fmts[0]);

        // Command pool + command buffers + sync primitives
        let mut cmd_pool: VkCommandPool = 0;
        unsafe { (fns.create_pool)(device, &VkCPoolCI { s_type: ST_CPOOL_CI, p_next: null(), flags: 2, fam: qfam }, null(), &mut cmd_pool) };
        let mut cmds = [null_mut(); MAX_FRAMES];
        unsafe { (fns.alloc_cmds)(device, &VkCmdAI { s_type: ST_CMD_AI, p_next: null(), pool: cmd_pool, level: 0, count: MAX_FRAMES as u32 }, cmds.as_mut_ptr()) };
        let mut img_avail = [0u64; MAX_FRAMES];
        let mut render_done = [0u64; MAX_FRAMES];
        let mut in_flight = [0u64; MAX_FRAMES];
        for i in 0..MAX_FRAMES {
            unsafe {
                (fns.create_sem)(device, &VkSemCI { s_type: ST_SEM_CI, p_next: null(), flags: 0 }, null(), &mut img_avail[i]);
                (fns.create_sem)(device, &VkSemCI { s_type: ST_SEM_CI, p_next: null(), flags: 0 }, null(), &mut render_done[i]);
                (fns.create_fence)(device, &VkFenceCI { s_type: ST_FENCE_CI, p_next: null(), flags: 1 }, null(), &mut in_flight[i]);
            }
        }

        // Render pass (attachment 0 = color, attachment 1 = D32_SFLOAT depth)
        let atts = [
            VkAttachDesc { flags: 0, fmt: sc_fmt.fmt, samp: 1, load: 1, store: 0, sload: 2, sstore: 1, init_l: 0, final_l: 1000001002 },
            VkAttachDesc { flags: 0, fmt: FMT_D32F, samp: 1, load: 1, store: 1, sload: 2, sstore: 1, init_l: 0, final_l: 3 },
        ];
        let col_ref = VkAttachRef { att: 0, layout: 2 }; // COLOR_ATTACHMENT_OPTIMAL
        let dep_ref = VkAttachRef { att: 1, layout: 3 }; // DEPTH_STENCIL_ATTACHMENT_OPTIMAL
        let sub = VkSubpassDesc { flags: 0, bp: 0, ic: 0, ir: null(), cc: 1, cr: &col_ref, rr: null(), dr: &dep_ref, pc: 0, pa: null() };
        let dep = VkSubpassDep { src: !0u32, dst: 0, ss: 0x0500, ds: 0x0500, sa: 0, da: 0x0380, df: 0 };
        let mut render_pass: VkRenderPass = 0;
        unsafe { (fns.create_rp)(device, &VkRenderPassCI { s_type: ST_RP_CI, p_next: null(), flags: 0, ac: 2, ad: atts.as_ptr(), sc: 1, sd: &sub, dc: 1, dd: &dep }, null(), &mut render_pass) };

        // Descriptor set layout: 0 = UNIFORM_BUFFER_DYNAMIC (8), 1 = COMBINED_IMAGE_SAMPLER (1), 2 = COMBINED_IMAGE_SAMPLER (1)
        let bindings = [
            VkDslBind { binding: 0, ty: 8, count: 1, stages: 0x11, imm: null() }, // VERTEX | FRAGMENT
            VkDslBind { binding: 1, ty: 1, count: 1, stages: 0x10, imm: null() }, // FRAGMENT
            VkDslBind { binding: 2, ty: 1, count: 1, stages: 0x10, imm: null() },
        ];
        let mut dsl: VkDescriptorSetLayout = 0;
        unsafe { (fns.create_dsl)(device, &VkDslCI { s_type: ST_DSL_CI, p_next: null(), flags: 0, bc: 3, bindings: bindings.as_ptr() }, null(), &mut dsl) };
        let mut pipe_layout: VkPipelineLayout = 0;
        unsafe { (fns.create_pl)(device, &VkPipeLayoutCI { s_type: ST_PIPE_LAYOUT_CI, p_next: null(), flags: 0, sc: 1, sl: &dsl, pc: 0, pr: null() }, null(), &mut pipe_layout) };

        // Shaders + Opaque & Blend pipelines
        let vs_code = emit_pbr_vs_spirv();
        let fs_code = emit_pbr_fs_spirv();
        let mut vs_mod: VkShaderModule = 0;
        let mut fs_mod: VkShaderModule = 0;
        unsafe {
            (fns.create_shader)(device, &VkShaderCI { s_type: ST_SHADER_CI, p_next: null(), flags: 0, size: vs_code.len() * 4, code: vs_code.as_ptr() }, null(), &mut vs_mod);
            (fns.create_shader)(device, &VkShaderCI { s_type: ST_SHADER_CI, p_next: null(), flags: 0, size: fs_code.len() * 4, code: fs_code.as_ptr() }, null(), &mut fs_mod);
        }
        let opaque_pipe = Self::make_pipeline(&fns, device, pipe_layout, render_pass, vs_mod, fs_mod, false)?;
        let blend_pipe = Self::make_pipeline(&fns, device, pipe_layout, render_pass, vs_mod, fs_mod, true)?;
        unsafe {
            (fns.destroy_shader)(device, vs_mod, null());
            (fns.destroy_shader)(device, fs_mod, null());
        }

        // Sampler (trilinear mipmap + repeat)
        let mut sampler: VkSampler = 0;
        unsafe {
            (fns.create_sampler)(device, &VkSamplerCI {
                s_type: ST_SAMPLER_CI, p_next: null(), flags: 0,
                mag: 1, min: 1, mip: 1, au: 0, av: 0, aw: 0,
                bias: 0.0, aniso_en: 0, max_aniso: 1.0, cmp_en: 0, cmp_op: 0,
                min_lod: 0.0, max_lod: 16.0, border: 0, unnorm: 0,
            }, null(), &mut sampler);
        }

        // Upload meshes
        let mut meshes = Vec::with_capacity(scene.meshes.len());
        for m in &scene.meshes {
            let vb_bytes = (m.vertices.len() * size_of::<Vertex>()) as u64;
            let ib_bytes = (m.indices.len() * 4) as u64;
            let (vb, vb_mem) = Self::alloc_buf(&fns, device, &mem_props, vb_bytes, 0x80, 0x6)?; // VERTEX_BUFFER
            let (ib, ib_mem) = Self::alloc_buf(&fns, device, &mem_props, ib_bytes, 0x40, 0x6)?; // INDEX_BUFFER
            unsafe {
                let mut p = null_mut();
                (fns.map_mem)(device, vb_mem, 0, vb_bytes, 0, &mut p);
                std::ptr::copy_nonoverlapping(m.vertices.as_ptr().cast::<u8>(), p.cast(), vb_bytes as usize);
                (fns.unmap_mem)(device, vb_mem);
                (fns.map_mem)(device, ib_mem, 0, ib_bytes, 0, &mut p);
                std::ptr::copy_nonoverlapping(m.indices.as_ptr().cast::<u8>(), p.cast(), ib_bytes as usize);
                (fns.unmap_mem)(device, ib_mem);
            }
            meshes.push(VkMesh { vb, vb_mem, ib, ib_mem, index_count: m.indices.len() as u32 });
        }

        // Upload 9-mip Albedo & Normal textures
        let albedo = Self::upload_mip_tex(&fns, device, queue, cmds[0], &mem_props, &scene.albedo_mips)?;
        let normal = Self::upload_mip_tex(&fns, device, queue, cmds[0], &mem_props, &scene.normal_mips)?;

        // Dynamic UBO buffer
        let ubo_total = (MAX_FRAMES * MAX_DRAWS * size_of::<DrawUniforms>()) as u64;
        let (ubo_buf, ubo_mem) = Self::alloc_buf(&fns, device, &mem_props, ubo_total, 0x10, 0x6)?; // UNIFORM_BUFFER
        let mut ubo_raw = null_mut();
        unsafe { (fns.map_mem)(device, ubo_mem, 0, ubo_total, 0, &mut ubo_raw) };

        // Descriptor pool & set
        let psizes = [VkDPoolSize { ty: 8, count: 1 }, VkDPoolSize { ty: 1, count: 2 }];
        let mut dpool: VkDescriptorPool = 0;
        unsafe { (fns.create_dpool)(device, &VkDPoolCI { s_type: ST_DPOOL_CI, p_next: null(), flags: 0, max_sets: 1, pc: 2, ps: psizes.as_ptr() }, null(), &mut dpool) };
        let mut dset: VkDescriptorSet = 0;
        unsafe { (fns.alloc_dsets)(device, &VkDSetAI { s_type: ST_DSET_AI, p_next: null(), pool: dpool, count: 1, layouts: &dsl }, &mut dset) };

        let ubo_info = VkDescBufInfo { buf: ubo_buf, off: 0, range: size_of::<DrawUniforms>() as u64 };
        let alb_info = VkDescImgInfo { sampler, view: albedo.view, layout: 5 }; // SHADER_READ_ONLY_OPTIMAL
        let nrm_info = VkDescImgInfo { sampler, view: normal.view, layout: 5 };
        let writes = [
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), set: dset, binding: 0, elem: 0, count: 1, ty: 8, img: null(), buf: &ubo_info, tbv: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), set: dset, binding: 1, elem: 0, count: 1, ty: 1, img: &alb_info, buf: null(), tbv: null() },
            VkWriteDS { s_type: ST_WRITE_DS, p_next: null(), set: dset, binding: 2, elem: 0, count: 1, ty: 1, img: &nrm_info, buf: null(), tbv: null() },
        ];
        unsafe { (fns.update_dsets)(device, 3, writes.as_ptr(), 0, null()) };

        let upload_ms = t_up.elapsed().as_secs_f64() * 1000.0;
        let w = desc.width.max(1);
        let h = desc.height.max(1);

        let mut this = Self {
            lib, instance, surface, phys, device, queue, mem_props, fns,
            sc_format: sc_fmt.fmt,
            swapchain: 0, sc_images: Vec::new(), sc_views: Vec::new(),
            depth: VkTex { img: 0, mem: 0, view: 0 },
            render_pass, fbs: Vec::new(),
            dsl, pipe_layout, opaque_pipe, blend_pipe, sampler,
            albedo, normal, meshes,
            ubo_buf, ubo_mem, ubo_ptr: ubo_raw.cast(),
            dpool, dset, cmd_pool, cmds, img_avail, render_done, in_flight,
            gpu_name, width: w, height: h, vsync: desc.vsync,
            slot: 0, frame_index: 0, upload_ms,
        };
        this.recreate_swapchain(w, h)?;
        Ok(this)
    }

    pub fn gpu_name(&self) -> &str { &self.gpu_name }

    pub fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError> {
        if let Some(gm2) = self.fns.get_mem2 {
            let mut b = VkMemBudget { s_type: ST_MEM_BUDGET, p_next: null_mut(), budget: [0; 16], usage: [0; 16] };
            let mut p2 = VkMemProps2 { s_type: ST_MEM_PROPS2, p_next: (&raw mut b).cast(), props: unsafe { std::mem::zeroed() } };
            unsafe { gm2(self.phys, &mut p2) };
            let (mut lb, mut lu, mut sb, mut su) = (0u64, 0u64, 0u64, 0u64);
            for i in 0..p2.props.hc.min(16) as usize {
                if (p2.props.heaps[i].flags & 1) != 0 {
                    lb = lb.max(b.budget[i]);
                    lu = lu.max(b.usage[i]);
                } else {
                    sb = sb.max(b.budget[i]);
                    su = su.max(b.usage[i]);
                }
            }
            return Ok(MemoryBudgetInfo { local_budget_bytes: lb, local_usage_bytes: lu, shared_budget_bytes: sb, shared_usage_bytes: su });
        }
        Ok(MemoryBudgetInfo::default())
    }

    fn find_mem(mp: &VkMemProps, bits: u32, req: u32) -> Option<u32> {
        for i in 0..mp.tc.min(32) {
            if (bits & (1 << i)) != 0 && (mp.types[i as usize].flags & req) == req {
                return Some(i);
            }
        }
        None
    }

    fn alloc_buf(fns: &RFns, dev: VkDevice, mp: &VkMemProps, size: u64, usage: u32, mem_flags: u32) -> Result<(VkBuffer, VkDeviceMemory), HalError> {
        let mut buf: VkBuffer = 0;
        unsafe { (fns.create_buf)(dev, &VkBufCI { s_type: ST_BUF_CI, p_next: null(), flags: 0, size: size.max(256), usage, sm: 0, qfc: 0, qfi: null() }, null(), &mut buf) };
        let mut reqs = VkMemReqs { size: 0, align: 0, bits: 0, _p: 0 };
        unsafe { (fns.get_buf_reqs)(dev, buf, &mut reqs) };
        let idx = Self::find_mem(mp, reqs.bits, mem_flags).ok_or_else(|| HalError::Backend("no Vulkan mem type".into()))?;
        let mut mem: VkDeviceMemory = 0;
        unsafe {
            (fns.alloc_mem)(dev, &VkMemAlloc { s_type: ST_MEM_ALLOC, p_next: null(), size: reqs.size, idx }, null(), &mut mem);
            (fns.bind_buf_mem)(dev, buf, mem, 0);
        }
        Ok((buf, mem))
    }

    fn create_img_2d(fns: &RFns, dev: VkDevice, mp: &VkMemProps, w: u32, h: u32, mips: u32, fmt: u32, usage: u32, aspect: u32) -> Result<VkTex, HalError> {
        let mut img: VkImage = 0;
        unsafe {
            (fns.create_img)(dev, &VkImgCI {
                s_type: ST_IMG_CI, p_next: null(), flags: 0, ty: 1, fmt,
                ext: VkExt3D { w, h, d: 1 }, mips, layers: 1, samp: 1, til: 0, usage, sm: 0, qfc: 0, qfi: null(), layout: 0,
            }, null(), &mut img);
        }
        let mut reqs = VkMemReqs { size: 0, align: 0, bits: 0, _p: 0 };
        unsafe { (fns.get_img_reqs)(dev, img, &mut reqs) };
        let idx = Self::find_mem(mp, reqs.bits, 1).ok_or_else(|| HalError::Backend("no DEVICE_LOCAL mem".into()))?;
        let mut mem: VkDeviceMemory = 0;
        unsafe {
            (fns.alloc_mem)(dev, &VkMemAlloc { s_type: ST_MEM_ALLOC, p_next: null(), size: reqs.size, idx }, null(), &mut mem);
            (fns.bind_img_mem)(dev, img, mem, 0);
        }
        let mut view: VkImageView = 0;
        unsafe {
            (fns.create_view)(dev, &VkViewCI {
                s_type: ST_VIEW_CI, p_next: null(), flags: 0, img, ty: 1, fmt, comp: [0; 4],
                range: VkSubRange { aspect, base_mip: 0, mips, base_layer: 0, layers: 1 },
            }, null(), &mut view);
        }
        Ok(VkTex { img, mem, view })
    }

    fn upload_mip_tex(fns: &RFns, dev: VkDevice, q: VkQueue, cmd: VkCommandBuffer, mp: &VkMemProps, mips: &[RgbaImage]) -> Result<VkTex, HalError> {
        let tex = Self::create_img_2d(fns, dev, mp, mips[0].width, mips[0].height, mips.len() as u32, FMT_RGBA8, 0x6, 1)?; // TRANSFER_DST | SAMPLED
        let mut total = 0u64;
        let mut copies = Vec::with_capacity(mips.len());
        for (i, m) in mips.iter().enumerate() {
            total = (total + 15) & !15;
            copies.push(VkBufImgCopy {
                buf_off: total, row_len: 0, img_h: 0,
                sub: VkSubLayers { aspect: 1, mip: i as u32, base_layer: 0, layers: 1 },
                off: VkOff3D { x: 0, y: 0, z: 0 },
                ext: VkExt3D { w: m.width, h: m.height, d: 1 },
            });
            total += (m.width as u64) * (m.height as u64) * 4;
        }
        let (stage, smem) = Self::alloc_buf(fns, dev, mp, total, 0x1, 0x6)?;
        unsafe {
            let mut ptr = null_mut();
            (fns.map_mem)(dev, smem, 0, total, 0, &mut ptr);
            for (i, m) in mips.iter().enumerate() {
                let dst = ptr.cast::<u8>().add(copies[i].buf_off as usize);
                std::ptr::copy_nonoverlapping(m.pixels.as_ptr().cast::<u8>(), dst, m.pixels.len() * 4);
            }
            (fns.unmap_mem)(dev, smem);

            (fns.reset_cmd)(cmd, 0);
            (fns.begin_cmd)(cmd, &VkCmdBI { s_type: ST_CMD_BI, p_next: null(), flags: 1, inh: null() });
            let range = VkSubRange { aspect: 1, base_mip: 0, mips: mips.len() as u32, base_layer: 0, layers: 1 };
            let to_dst = VkImgBarrier { s_type: ST_IMG_BARRIER, p_next: null(), sa: 0, da: 0x1000, ol: 0, nl: 7, sq: !0u32, dq: !0u32, img: tex.img, range };
            (fns.cmd_barrier)(cmd, 0x1, 0x1000, 0, 0, null(), 0, null(), 1, &to_dst);
            (fns.cmd_copy_b2i)(cmd, stage, tex.img, 7, copies.len() as u32, copies.as_ptr());
            let to_ro = VkImgBarrier { s_type: ST_IMG_BARRIER, p_next: null(), sa: 0x1000, da: 0x20, ol: 7, nl: 5, sq: !0u32, dq: !0u32, img: tex.img, range };
            (fns.cmd_barrier)(cmd, 0x1000, 0x80, 0, 0, null(), 0, null(), 1, &to_ro);
            (fns.end_cmd)(cmd);

            let sub = VkSubmit { s_type: ST_SUBMIT, p_next: null(), wc: 0, ws: null(), wsm: null(), cc: 1, cb: &cmd, sc: 0, ss: null() };
            (fns.queue_submit)(q, 1, &sub, 0);
            (fns.wait_idle)(dev);
            (fns.destroy_buf)(dev, stage, null());
            (fns.free_mem)(dev, smem, null());
        }
        Ok(tex)
    }

    fn make_pipeline(fns: &RFns, dev: VkDevice, layout: VkPipelineLayout, rp: VkRenderPass, vs: VkShaderModule, fs: VkShaderModule, blend: bool) -> Result<VkPipeline, HalError> {
        let stages = [
            VkStageCI { s_type: ST_STAGE_CI, p_next: null(), flags: 0, stage: 0x1, module: vs, name: c"main".as_ptr(), spec: null() },
            VkStageCI { s_type: ST_STAGE_CI, p_next: null(), flags: 0, stage: 0x10, module: fs, name: c"main".as_ptr(), spec: null() },
        ];
        let vbind = VkVtxBind { binding: 0, stride: size_of::<Vertex>() as u32, rate: 0 };
        let vattrs = [
            VkVtxAttr { loc: 0, binding: 0, fmt: 106, off: 0 },  // R32G32B32_SFLOAT
            VkVtxAttr { loc: 1, binding: 0, fmt: 106, off: 12 },
            VkVtxAttr { loc: 2, binding: 0, fmt: 103, off: 24 }, // R32G32_SFLOAT
            VkVtxAttr { loc: 3, binding: 0, fmt: 109, off: 32 }, // R32G32B32A32_SFLOAT
        ];
        let vi = VkVtxInputCI { s_type: ST_VTX_IN_CI, p_next: null(), flags: 0, bc: 1, b: &vbind, ac: 4, a: vattrs.as_ptr() };
        let ia = VkIaCI { s_type: ST_IA_CI, p_next: null(), flags: 0, topo: 3, restart: 0 }; // TRIANGLE_LIST
        let vp = VkVpCI { s_type: ST_VP_CI, p_next: null(), flags: 0, vc: 1, vp: null(), sc: 1, sr: null() };
        let rast = VkRastCI { s_type: ST_RAST_CI, p_next: null(), flags: 0, clamp: 0, disc: 0, poly: 0, cull: 0, front: 0, bias_en: 0, bias_c: 0.0, bias_cl: 0.0, bias_s: 0.0, line_w: 1.0 };
        let ms = VkMsCI { s_type: ST_MS_CI, p_next: null(), flags: 0, samp: 1, ss_en: 0, min_ss: 1.0, mask: null(), a2c: 0, a2o: 0 };
        let ds = VkDsCI { s_type: ST_DS_CI, p_next: null(), flags: 0, d_test: 1, d_write: u32::from(!blend), d_op: 1, db_test: 0, s_test: 0, front: [0; 7], back: [0; 7], min_b: 0.0, max_b: 1.0 }; // LESS = 1
        let batt = VkBlendAtt { blend_en: u32::from(blend), src_c: 6, dst_c: 7, op_c: 0, src_a: 1, dst_a: 7, op_a: 0, mask: 0xF }; // SRC_ALPHA=6, ONE_MINUS_SRC_ALPHA=7
        let bci = VkBlendCI { s_type: ST_BLEND_CI, p_next: null(), flags: 0, logic_en: 0, logic_op: 0, ac: 1, atts: &batt, consts: [0.0; 4] };
        let dyn_states = [0u32, 1u32]; // VIEWPORT, SCISSOR
        let dci = VkDynCI { s_type: ST_DYN_CI, p_next: null(), flags: 0, dc: 2, states: dyn_states.as_ptr() };
        let pci = VkGfxPipeCI { s_type: ST_GFX_PIPE_CI, p_next: null(), flags: 0, sc: 2, stages: stages.as_ptr(), vi: &vi, ia: &ia, tess: null(), vp: &vp, rast: &rast, ms: &ms, ds: &ds, blend: &bci, dyn_s: &dci, layout, rp, subpass: 0, base_p: 0, base_i: -1 };
        let mut pipe: VkPipeline = 0;
        let res = unsafe { (fns.create_gfx_pipes)(dev, 0, 1, &pci, null(), &mut pipe) };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateGraphicsPipelines: {res}")));
        }
        Ok(pipe)
    }

    fn destroy_sc_objs(&mut self) {
        for fb in self.fbs.drain(..) { unsafe { (self.fns.destroy_fb)(self.device, fb, null()) }; }
        for v in self.sc_views.drain(..) { unsafe { (self.fns.destroy_view)(self.device, v, null()) }; }
        self.sc_images.clear();
        if self.depth.view != 0 {
            unsafe {
                (self.fns.destroy_view)(self.device, self.depth.view, null());
                (self.fns.destroy_img)(self.device, self.depth.img, null());
                (self.fns.free_mem)(self.device, self.depth.mem, null());
            }
            self.depth = VkTex { img: 0, mem: 0, view: 0 };
        }
        if self.swapchain != 0 {
            unsafe { (self.fns.destroy_sc)(self.device, self.swapchain, null()) };
            self.swapchain = 0;
        }
    }

    pub fn recreate_swapchain(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        unsafe { let _ = (self.fns.wait_idle)(self.device); }
        self.destroy_sc_objs();

        let mut caps: VkSurfCaps = unsafe { std::mem::zeroed() };
        unsafe { (self.fns.get_caps)(self.phys, self.surface, &mut caps) };
        let ext = if caps.cur.w != u32::MAX && caps.cur.w > 0 {
            caps.cur
        } else {
            VkExt2D { w: width.max(1), h: height.max(1) }
        };
        let mut min_c = 3u32.max(caps.min_c);
        if caps.max_c > 0 { min_c = min_c.min(caps.max_c); }

        // Usage: COLOR_ATTACHMENT (0x10) | TRANSFER_SRC (0x1) for parity frame readback!
        let mut sc: VkSwapchainKHR = 0;
        let res = unsafe {
            (self.fns.create_sc)(self.device, &VkSwapCI {
                s_type: ST_SC_CI, p_next: null(), flags: 0, surf: self.surface,
                min_c, fmt: self.sc_format, cs: 0, ext, layers: 1,
                usage: 0x11, sm: 0, qfc: 0, qfi: null(), pt: caps.ct, ca: 1,
                pm: if self.vsync { 2 } else { 0 }, clip: 1, old: 0,
            }, null(), &mut sc)
        };
        if res != VK_SUCCESS {
            return Err(HalError::Backend(format!("vkCreateSwapchainKHR: {res}")));
        }

        let mut ic = 0u32;
        unsafe { (self.fns.get_sc_imgs)(self.device, sc, &mut ic, null_mut()) };
        let mut imgs = vec![0u64; ic as usize];
        unsafe { (self.fns.get_sc_imgs)(self.device, sc, &mut ic, imgs.as_mut_ptr()) };

        self.depth = Self::create_img_2d(&self.fns, self.device, &self.mem_props, ext.w, ext.h, 1, FMT_D32F, 0x20, 2)?; // DEPTH_STENCIL_ATTACHMENT, aspect DEPTH=2
        let mut views = Vec::with_capacity(imgs.len());
        let mut fbs = Vec::with_capacity(imgs.len());
        for &img in &imgs {
            let mut v: VkImageView = 0;
            unsafe {
                (self.fns.create_view)(self.device, &VkViewCI {
                    s_type: ST_VIEW_CI, p_next: null(), flags: 0, img, ty: 1, fmt: self.sc_format, comp: [0; 4],
                    range: VkSubRange { aspect: 1, base_mip: 0, mips: 1, base_layer: 0, layers: 1 },
                }, null(), &mut v);
            }
            let fb_atts = [v, self.depth.view];
            let mut fb: VkFramebuffer = 0;
            unsafe {
                (self.fns.create_fb)(self.device, &VkFbCI {
                    s_type: ST_FB_CI, p_next: null(), flags: 0, rp: self.render_pass,
                    ac: 2, atts: fb_atts.as_ptr(), w: ext.w, h: ext.h, layers: 1,
                }, null(), &mut fb);
            }
            views.push(v);
            fbs.push(fb);
        }
        self.swapchain = sc;
        self.sc_images = imgs;
        self.sc_views = views;
        self.fbs = fbs;
        self.width = ext.w;
        self.height = ext.h;
        Ok(())
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<(), HalError> {
        self.recreate_swapchain(w, h)
    }

    pub fn wait_idle(&mut self) -> Result<(), HalError> {
        unsafe { let _ = (self.fns.wait_idle)(self.device); }
        Ok(())
    }

    pub fn render_scene(
        &mut self,
        scene: &ParityScene,
        cam: &Camera,
        light_dir: [f32; 3],
        capture: bool,
    ) -> Result<(FramePresentReport, Option<RgbaImage>), HalError> {
        let t0 = Instant::now();
        let slot = self.slot;
        let fence = self.in_flight[slot];
        let avail = self.img_avail[slot];
        let done = self.render_done[slot];
        let cmd = self.cmds[slot];

        unsafe { (self.fns.wait_fences)(self.device, 1, &fence, 1, 5_000_000_000) };
        let mut img_idx = 0u32;
        let ares = unsafe { (self.fns.acquire)(self.device, self.swapchain, 5_000_000_000, avail, 0, &mut img_idx) };
        if ares == VK_ERROR_OUT_OF_DATE_KHR {
            return Err(HalError::SwapchainOutOfDate);
        }
        if ares != VK_SUCCESS && ares != VK_SUBOPTIMAL_KHR {
            return Err(HalError::Backend(format!("acquire: {ares}")));
        }

        let view = mat4_look_at_lh(cam.position, cam.target, cam.up);
        let proj = mat4_perspective_lh_zo(cam.fov_y_radians, (self.width as f32) / (self.height as f32), cam.near_z, cam.far_z);
        let vp = mat4_mul(proj, view);

        let rb_bytes = (self.width as u64) * (self.height as u64) * 4;
        let rb = if capture {
            Some(Self::alloc_buf(&self.fns, self.device, &self.mem_props, rb_bytes, 0x2, 0x6)?) // TRANSFER_DST + HOST_VISIBLE
        } else {
            None
        };

        unsafe {
            (self.fns.reset_fences)(self.device, 1, &fence);
            (self.fns.reset_cmd)(cmd, 0);
            (self.fns.begin_cmd)(cmd, &VkCmdBI { s_type: ST_CMD_BI, p_next: null(), flags: 1, inh: null() });

            let clear_vals = [
                VkClearVal { color: [0.09, 0.12, 0.18, 1.0] },
                VkClearVal { depth: [1.0, 0.0] },
            ];
            (self.fns.cmd_begin_rp)(cmd, &VkRpBI {
                s_type: ST_RP_BI, p_next: null(), rp: self.render_pass, fb: self.fbs[img_idx as usize],
                area: VkRect2D { off: VkOff2D { x: 0, y: 0 }, ext: VkExt2D { w: self.width, h: self.height } },
                cc: 2, cv: clear_vals.as_ptr(),
            }, 0);

            // Negative viewport height matches D3D12 clip-space Y orientation 1:1!
            let vp_rect = VkViewport { x: 0.0, y: self.height as f32, w: self.width as f32, h: -(self.height as f32), min_d: 0.0, max_d: 1.0 };
            let sc_rect = VkRect2D { off: VkOff2D { x: 0, y: 0 }, ext: VkExt2D { w: self.width, h: self.height } };
            (self.fns.cmd_set_vp)(cmd, 0, 1, &vp_rect);
            (self.fns.cmd_set_sc)(cmd, 0, 1, &sc_rect);

            let mut draw_slot = 0usize;
            for pass_blend in [false, true] {
                (self.fns.cmd_bind_pipe)(cmd, 0, if pass_blend { self.blend_pipe } else { self.opaque_pipe });
                for obj in &scene.objects {
                    if obj.alpha_blend != pass_blend || draw_slot >= MAX_DRAWS {
                        continue;
                    }
                    let model = mat4_trs_y(obj.position, obj.rotation_y, obj.scale);
                    let mvp = mat4_mul(vp, model);
                    let u = DrawUniforms {
                        mvp, model,
                        cam_pos: [cam.position[0], cam.position[1], cam.position[2], 1.0],
                        light_dir: [light_dir[0], light_dir[1], light_dir[2], 0.0],
                        base_color: obj.base_color,
                        pbr_params: [obj.metallic, obj.roughness, obj.base_color[3], if obj.use_normal_map { 1.0 } else { 0.0 }],
                        _pad: [[0.0; 4]; 4],
                    };
                    let ubo_off = (slot * MAX_DRAWS + draw_slot) * size_of::<DrawUniforms>();
                    std::ptr::copy_nonoverlapping((&raw const u).cast::<u8>(), self.ubo_ptr.add(ubo_off), size_of::<DrawUniforms>());
                    let dyn_off = ubo_off as u32;
                    (self.fns.cmd_bind_ds)(cmd, 0, self.pipe_layout, 0, 1, &self.dset, 1, &dyn_off);

                    let mesh = &self.meshes[obj.mesh_index];
                    let zero_off = 0u64;
                    (self.fns.cmd_bind_vb)(cmd, 0, 1, &mesh.vb, &zero_off);
                    (self.fns.cmd_bind_ib)(cmd, mesh.ib, 0, 1); // UINT32 = 1
                    (self.fns.cmd_draw_idx)(cmd, mesh.index_count, 1, 0, 0, 0);
                    draw_slot += 1;
                }
            }
            (self.fns.cmd_end_rp)(cmd);

            if let Some((rb_buf, _)) = rb {
                let sc_img = self.sc_images[img_idx as usize];
                let range = VkSubRange { aspect: 1, base_mip: 0, mips: 1, base_layer: 0, layers: 1 };
                let to_src = VkImgBarrier { s_type: ST_IMG_BARRIER, p_next: null(), sa: 0x100, da: 0x800, ol: 1000001002, nl: 6, sq: !0u32, dq: !0u32, img: sc_img, range };
                (self.fns.cmd_barrier)(cmd, 0x400, 0x1000, 0, 0, null(), 0, null(), 1, &to_src);
                let copy = VkBufImgCopy { buf_off: 0, row_len: 0, img_h: 0, sub: VkSubLayers { aspect: 1, mip: 0, base_layer: 0, layers: 1 }, off: VkOff3D { x: 0, y: 0, z: 0 }, ext: VkExt3D { w: self.width, h: self.height, d: 1 } };
                (self.fns.cmd_copy_i2b)(cmd, sc_img, 6, rb_buf, 1, &copy);
                let to_pres = VkImgBarrier { s_type: ST_IMG_BARRIER, p_next: null(), sa: 0x800, da: 0, ol: 6, nl: 1000001002, sq: !0u32, dq: !0u32, img: sc_img, range };
                (self.fns.cmd_barrier)(cmd, 0x1000, 0x2000, 0, 0, null(), 0, null(), 1, &to_pres);
            }
            (self.fns.end_cmd)(cmd);

            let wait_stage = 0x400u32; // COLOR_ATTACHMENT_OUTPUT
            (self.fns.queue_submit)(self.queue, 1, &VkSubmit {
                s_type: ST_SUBMIT, p_next: null(), wc: 1, ws: &avail, wsm: &wait_stage,
                cc: 1, cb: &cmd, sc: 1, ss: &done,
            }, fence);
            let pres = (self.fns.present)(self.queue, &VkPresent {
                s_type: ST_PRESENT, p_next: null(), wc: 1, ws: &done, scc: 1, scs: &self.swapchain, ii: &img_idx, res: null_mut(),
            });
            if pres == VK_ERROR_OUT_OF_DATE_KHR {
                return Err(HalError::SwapchainOutOfDate);
            }
        }

        let captured = if let Some((rb_buf, rb_mem)) = rb {
            unsafe { (self.fns.wait_fences)(self.device, 1, &fence, 1, 5_000_000_000) };
            let mut img = RgbaImage::new(self.width, self.height);
            let mut ptr = null_mut();
            unsafe { (self.fns.map_mem)(self.device, rb_mem, 0, rb_bytes, 0, &mut ptr) };
            let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), rb_bytes as usize) };
            let is_bgra = self.sc_format == FMT_BGRA8;
            for i in 0..(self.width as usize * self.height as usize) {
                let o = i * 4;
                img.pixels[i] = if is_bgra {
                    [bytes[o + 2], bytes[o + 1], bytes[o], 255]
                } else {
                    [bytes[o], bytes[o + 1], bytes[o + 2], 255]
                };
            }
            unsafe {
                (self.fns.unmap_mem)(self.device, rb_mem);
                (self.fns.destroy_buf)(self.device, rb_buf, null());
                (self.fns.free_mem)(self.device, rb_mem, null());
            }
            Some(img)
        } else {
            None
        };

        self.slot = (self.slot + 1) % MAX_FRAMES;
        self.frame_index += 1;

        Ok((
            FramePresentReport {
                frame_index: self.frame_index,
                backend: BackendKind::Vulkan,
                gpu_name: self.gpu_name.clone(),
                width: self.width,
                height: self.height,
                frame_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
            },
            captured,
        ))
    }
}

impl Drop for VulkanRaster3D {
    fn drop(&mut self) {
        unsafe { let _ = (self.fns.wait_idle)(self.device); }
        for i in 0..MAX_FRAMES {
            unsafe {
                (self.fns.destroy_fence)(self.device, self.in_flight[i], null());
                (self.fns.destroy_sem)(self.device, self.render_done[i], null());
                (self.fns.destroy_sem)(self.device, self.img_avail[i], null());
            }
        }
        unsafe {
            (self.fns.destroy_pool)(self.device, self.cmd_pool, null());
            (self.fns.destroy_dpool)(self.device, self.dpool, null());
            (self.fns.unmap_mem)(self.device, self.ubo_mem);
            (self.fns.destroy_buf)(self.device, self.ubo_buf, null());
            (self.fns.free_mem)(self.device, self.ubo_mem, null());
        }
        for m in self.meshes.drain(..) {
            unsafe {
                (self.fns.destroy_buf)(self.device, m.vb, null());
                (self.fns.free_mem)(self.device, m.vb_mem, null());
                (self.fns.destroy_buf)(self.device, m.ib, null());
                (self.fns.free_mem)(self.device, m.ib_mem, null());
            }
        }
        for t in [&self.albedo, &self.normal] {
            unsafe {
                (self.fns.destroy_view)(self.device, t.view, null());
                (self.fns.destroy_img)(self.device, t.img, null());
                (self.fns.free_mem)(self.device, t.mem, null());
            }
        }
        unsafe {
            (self.fns.destroy_sampler)(self.device, self.sampler, null());
            (self.fns.destroy_pipe)(self.device, self.opaque_pipe, null());
            (self.fns.destroy_pipe)(self.device, self.blend_pipe, null());
            (self.fns.destroy_pl)(self.device, self.pipe_layout, null());
            (self.fns.destroy_dsl)(self.device, self.dsl, null());
        }
        self.destroy_sc_objs();
        unsafe {
            (self.fns.destroy_rp)(self.device, self.render_pass, null());
            (self.fns.destroy_dev)(self.device, null());
            (self.fns.destroy_surf)(self.instance, self.surface, null());
            (self.fns.destroy_inst)(self.instance, null());
            FreeLibrary(self.lib);
        }
    }
}
