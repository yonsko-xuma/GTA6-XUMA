//! XUMA Hardware Abstraction Layer (`xuma-hal`).
//!
//! 100% graphics-API-agnostic types, opaque generational handles, capability
//! descriptors, scene/rendering contracts, and backend traits shared by
//! `xuma-core`, `xuma-mem`, `xuma-backend-d3d12`, and `xuma-backend-vulkan`.
//!
//! Invariant: This crate MUST NEVER depend on Direct3D 12, DXGI, Vulkan, or any external runtime.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Concrete graphics API backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BackendKind {
    D3D12,
    Vulkan,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::D3D12 => "D3D12",
            Self::Vulkan => "VULKAN",
        }
    }
}

/// User/launcher backend selection mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BackendPreference {
    /// Automatic selection based on compatibility, capabilities, and measured benchmarks.
    Auto,
    /// Force DirectX 12 backend.
    D3D12,
    /// Force Vulkan backend.
    Vulkan,
    /// Custom per-subsystem overrides (still resolves to a concrete backend).
    Custom,
}

impl BackendPreference {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "d3d12" | "dx12" => Self::D3D12,
            "vulkan" | "vk" => Self::Vulkan,
            "custom" => Self::Custom,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::D3D12 => "D3D12",
            Self::Vulkan => "VULKAN",
            Self::Custom => "CUSTOM",
        }
    }
}

/// Opaque generational handles for GPU resources.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BufferId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HeapId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FenceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PipelineId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SamplerId(pub u64);

/// Non-blocking DMA upload completion ticket returned by N-in-flight async upload rings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UploadTicket(pub u64);

/// Platform-neutral native window handle (e.g., Win32 `HWND` + `HINSTANCE` as opaque integers).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowHandle {
    pub raw_window: usize,
    pub raw_instance: usize,
}

/// Logical presentation surface descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceDesc {
    pub window: WindowHandle,
    pub width: u32,
    pub height: u32,
}

/// API-agnostic texture/swapchain pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextureFormat {
    Rgba8Unorm,
    Rgba8Srgb,
    Bgra8Unorm,
    Bgra8Srgb,
    Rgba16Float,
    Depth32Float,
    Bc7Unorm,
    Bc7Srgb,
    Bc5Unorm,
}

/// Texture usage bitflags (API-agnostic).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextureUsage(pub u32);

impl TextureUsage {
    pub const SAMPLED: Self = Self(1 << 0);
    pub const RENDER_TARGET: Self = Self(1 << 1);
    pub const DEPTH_STENCIL: Self = Self(1 << 2);
    pub const STORAGE: Self = Self(1 << 3);
    pub const TRANSFER_SRC: Self = Self(1 << 4);
    pub const TRANSFER_DST: Self = Self(1 << 5);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureDesc {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub format: TextureFormat,
    pub usage: TextureUsage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterMode {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddressMode {
    Repeat,
    ClampToEdge,
    Mirror,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamplerDesc {
    pub mag_filter: FilterMode,
    pub min_filter: FilterMode,
    pub mip_filter: FilterMode,
    pub address_u: AddressMode,
    pub address_v: AddressMode,
    pub max_anisotropy: u8,
}

/// Swapchain creation parameters shared by D3D12 and Vulkan backends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapchainDesc {
    pub width: u32,
    pub height: u32,
    pub buffer_count: u32,
    pub format: TextureFormat,
    pub vsync: bool,
}

impl Default for SwapchainDesc {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            buffer_count: 3,
            format: TextureFormat::Rgba8Unorm,
            vsync: true,
        }
    }
}

/// Render pass clear & load configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderPassDesc {
    pub clear_color: [f32; 4],
    pub clear_depth: Option<f32>,
}

/// Graphics pipeline state description (API-agnostic).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphicsPipelineDesc {
    pub color_format: TextureFormat,
    pub depth_format: Option<TextureFormat>,
    pub depth_write: bool,
    pub alpha_blend: bool,
    pub cull_backface: bool,
}

/// Standard 3D PBR vertex layout shared across D3D12 and Vulkan.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub tangent: [f32; 4],
}
const _: () = assert!(size_of::<Vertex>() == 48);

/// CPU-side indexed mesh payload ready for backend upload.
#[derive(Clone, Debug)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

/// PBR material parameters (metallic-roughness workflow).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialDesc {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub albedo_tex: Option<ImageId>,
    pub normal_tex: Option<ImageId>,
    pub alpha_blend: bool,
}

/// 3D perspective camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub position: [f32; 3],
    pub target: [f32; 3],
    pub up: [f32; 3],
    pub fov_y_radians: f32,
    pub near_z: f32,
    pub far_z: f32,
}

/// Per-frame scene submission payload for the unified renderer.
#[derive(Clone, Debug)]
pub struct SceneFrame {
    pub frame_index: u64,
    pub clear_color: [f32; 4],
    pub camera: Camera,
    pub light_dir: [f32; 3],
    pub light_color: [f32; 3],
}

/// Measured report returned by a backend after presenting a real frame.
#[derive(Clone, Debug)]
pub struct FramePresentReport {
    pub frame_index: u64,
    pub backend: BackendKind,
    pub gpu_name: String,
    pub width: u32,
    pub height: u32,
    pub frame_time_ms: f64,
}

/// Physical memory placement tier across discrete/UMA architectures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemoryTier {
    LocalVram,
    UploadReBar,
    HostStaging,
    HostReadback,
    SystemBacking,
}

/// Logical resource kind used by classification & placement policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceKind {
    RenderTarget,
    DepthStencil,
    SampledTexture,
    ConstantBuffer,
    VertexIndexBuffer,
    StructuredBuffer,
    Window,
}

impl ResourceKind {
    pub fn gpu_upload_eligible(self) -> bool {
        matches!(
            self,
            Self::ConstantBuffer | Self::VertexIndexBuffer | Self::StructuredBuffer | Self::Window
        )
    }

    pub fn non_evictable(self) -> bool {
        matches!(self, Self::RenderTarget | Self::DepthStencil)
    }
}

/// Three-tier adaptive residency classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResourceTier {
    Hot,
    Dynamic,
    Cold,
}

/// Transfer route verdict produced by `xuma-mem`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TransferRoute {
    GpuUploadHeap,
    AsyncCopyQueue,
    ConventionalDirect,
}

/// Hardware execution queue family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QueueKind {
    Graphics,
    Compute,
    Transfer,
}

/// Live adapter memory budget snapshot returned by a backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryBudgetInfo {
    pub local_budget_bytes: u64,
    pub local_usage_bytes: u64,
    pub shared_budget_bytes: u64,
    pub shared_usage_bytes: u64,
}

/// Backend capability summary exposed to `xuma-core` and `xuma-mem`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GfxCapabilities {
    pub backend: Option<BackendKind>,
    pub gpu_upload_rebar: bool,
    pub async_transfer_queue: bool,
    pub async_compute_queue: bool,
    pub sparse_resources: bool,
    pub timeline_sync: bool,
    pub bindless_descriptors: bool,
    pub ray_tracing_hardware: bool,
    pub dedicated_vram_bytes: u64,
    pub rebar_heap_bytes: u64,
}

#[derive(Debug, Error)]
pub enum HalError {
    #[error("backend {0:?} is not available on this system")]
    BackendUnavailable(BackendKind),
    #[error("out of device memory (requested {requested} bytes in {tier:?})")]
    OutOfMemory { requested: u64, tier: MemoryTier },
    #[error("invalid resource handle {0}")]
    InvalidHandle(u64),
    #[error("swapchain out of date — resize required")]
    SwapchainOutOfDate,
    #[error("synchronization timeout or device lost (fence={fence_value})")]
    DeviceLost { fence_value: u64 },
    #[error("backend error: {0}")]
    Backend(String),
}

/// Low-level device contract implemented by D3D12 and Vulkan backends.
pub trait GfxDevice: Send + Sync {
    fn backend_kind(&self) -> BackendKind;
    fn capabilities(&self) -> GfxCapabilities;
    fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError>;
    fn create_buffer(
        &self,
        size_bytes: u64,
        tier: MemoryTier,
        kind: ResourceKind,
    ) -> Result<BufferId, HalError>;
    fn destroy_buffer(&self, id: BufferId) -> Result<(), HalError>;
    /// Uploads `data` from host RAM into GPU buffer `dst` via the backend's transfer queue, returning transfer time in ms.
    fn upload_to_buffer(&self, dst: BufferId, data: &[u8]) -> Result<f64, HalError>;
    /// Reads `out.len()` bytes back from GPU buffer `src` into host RAM via the backend's transfer queue, returning transfer time in ms.
    fn readback_from_buffer(&self, src: BufferId, out: &mut [u8]) -> Result<f64, HalError>;
    fn create_fence(&self, initial_value: u64) -> Result<FenceId, HalError>;
    fn completed_fence_value(&self, fence: FenceId) -> Result<u64, HalError>;
    fn wait_fence_cpu(&self, fence: FenceId, value: u64, timeout_ms: u32) -> Result<bool, HalError>;
}

/// Swapchain contract for real presentation backends.
pub trait GfxSwapchain {
    fn dimensions(&self) -> (u32, u32);
    fn buffer_count(&self) -> u32;
    fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError>;
}

/// Command encoder contract for GPU render/clear passes.
pub trait GfxCommandEncoder {
    fn begin_render_pass(&mut self, desc: &RenderPassDesc) -> Result<(), HalError>;
    fn end_render_pass(&mut self) -> Result<(), HalError>;
}

/// Unified presentation & rendering backend contract owned by `xuma-core`.
pub trait GfxRenderer {
    fn backend_kind(&self) -> BackendKind;
    fn gpu_name(&self) -> &str;
    fn dimensions(&self) -> (u32, u32);
    fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError>;
    fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError>;
    fn render_clear_frame(&mut self, clear_color: [f32; 4]) -> Result<FramePresentReport, HalError>;
    fn wait_idle(&mut self) -> Result<(), HalError>;
}
