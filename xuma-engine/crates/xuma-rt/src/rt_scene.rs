//! API-independent Hardware Ray Tracing Scene & Dispatch Data (`xuma-rt/src/rt_scene.rs`).
//!
//! Shared 1:1 by both DirectX 12 DXR 1.1 (`ID3D12Device5` + `RayQuery`) and
//! Vulkan Ray Tracing (`VK_KHR_acceleration_structure` + `VK_KHR_ray_query`).

use xuma_hal::{BackendKind, Camera};

use crate::GBufferPixel;

/// Compiled DXIL SM 6.5 Compute Shader (`RayQuery` DXR 1.1) built from `shaders/xuma_rt_trace.hlsl`.
pub const XUMA_RT_D3D12_DXIL: &[u8] = include_bytes!("../shaders/xuma_rt_d3d12.dxil");

/// Compiled DXIL SM 6.5 GPU Compute À-Trous Denoiser built from `shaders/xuma_rt_denoise.hlsl`.
pub const XUMA_RT_DENOISE_D3D12_DXIL: &[u8] = include_bytes!("../shaders/xuma_rt_denoise_d3d12.dxil");

/// 256-byte aligned uniform block for the GPU Compute À-Trous Denoiser.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DenoiseParams {
    pub width: u32,
    pub height: u32,
    pub step_size: i32,
    pub sigma_color_sq: f32,
    pub sigma_normal: f32,
    pub sigma_depth: f32,
    pub _pad0: f32,
    pub _pad1: f32,
    pub _pad_tail: [u32; 56],
}
const _: () = assert!(size_of::<DenoiseParams>() == 256);

/// 256-byte aligned uniform block shared identically by D3D12 DXIL and Vulkan SPIR-V RT shaders.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RtParams {
    /// `xyz = camera origin, w = tan(fov_y / 2)`
    pub cam_pos: [f32; 4],
    /// `xyz = forward, w = aspect`
    pub cam_fwd: [f32; 4],
    /// `xyz = right, w = shadow_softness`
    pub cam_right: [f32; 4],
    /// `xyz = up, w = frame_seed`
    pub cam_up: [f32; 4],
    /// `xyz = normalized light dir, w = spp as f32`
    pub light_dir: [f32; 4],
    /// `x = width, y = height, z = spp, w = tri_count`
    pub dims: [u32; 4],
    pub _pad: [[u32; 4]; 10],
}
const _: () = assert!(size_of::<RtParams>() == 256);

/// 128-byte world-space triangle record indexed by `CommittedPrimitiveIndex()` on GPU.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuRtTri {
    /// `xyz = v0, w = u0`
    pub v0: [f32; 4],
    /// `xyz = v1, w = u1`
    pub v1: [f32; 4],
    /// `xyz = v2, w = u2`
    pub v2: [f32; 4],
    /// `xyz = n0, w = uv_v0`
    pub n0: [f32; 4],
    /// `xyz = n1, w = uv_v1`
    pub n1: [f32; 4],
    /// `xyz = n2, w = uv_v2`
    pub n2: [f32; 4],
    /// `rgba`
    pub base_color: [f32; 4],
    /// `x = metallic, y = roughness, z = reflectivity, w = checker_scale`
    pub pbr_params: [f32; 4],
}
const _: () = assert!(size_of::<GpuRtTri>() == 128);

/// Complete GPU-ready RT scene geometry (vertex buffer for BLAS + metadata buffer for shading).
#[derive(Clone, Debug)]
pub struct RtSceneGeometry {
    /// Flat world-space positions (3 vertices per triangle) fed directly into hardware BLAS build.
    pub blas_vertices: Vec<[f32; 3]>,
    /// Per-triangle shading metadata (`tris[prim_idx]`).
    pub triangles: Vec<GpuRtTri>,
}

/// Real GPU-measured hardware RT visual execution result.
#[derive(Clone, Debug)]
pub struct RtVisualOutput {
    pub backend: BackendKind,
    pub gpu_name: String,
    pub width: u32,
    pub height: u32,
    pub spp: u32,
    pub triangle_count: u32,
    pub blas_bytes: u64,
    pub tlas_bytes: u64,
    pub scratch_bytes: u64,
    pub blas_build_ms: f64,
    pub tlas_build_ms: f64,
    pub tlas_refit_ms: f64,
    pub rt_dispatch_ms: f64,
    pub gpu_denoise_ms: f64,
    pub radiance: Vec<[f32; 3]>,
    pub denoised_radiance: Vec<[f32; 3]>,
    pub gbuf: Vec<GBufferPixel>,
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

impl RtParams {
    pub fn from_camera(
        cam: &Camera,
        light_dir: [f32; 3],
        width: u32,
        height: u32,
        spp: u32,
        shadow_softness: f32,
        frame_seed: u32,
        tri_count: u32,
    ) -> Self {
        let fwd = norm3(sub3(cam.target, cam.position));
        // Left-handed basis matching xuma-render's mat4_look_at_lh:
        // right = normalize(cross(up, fwd)), cam_up = cross(fwd, right)
        let right = norm3(cross3(cam.up, fwd));
        let up = cross3(fwd, right);
        let l = norm3(light_dir);
        Self {
            cam_pos: [
                cam.position[0],
                cam.position[1],
                cam.position[2],
                (cam.fov_y_radians * 0.5).tan(),
            ],
            cam_fwd: [fwd[0], fwd[1], fwd[2], (width as f32) / (height as f32)],
            cam_right: [right[0], right[1], right[2], shadow_softness],
            cam_up: [up[0], up[1], up[2], frame_seed as f32],
            light_dir: [l[0], l[1], l[2], spp as f32],
            dims: [width, height, spp, tri_count],
            _pad: [[0; 4]; 10],
        }
    }
}

fn transform_pos(p: [f32; 3], pos: [f32; 3], rot_y: f32, scale: [f32; 3]) -> [f32; 3] {
    let sx = p[0] * scale[0];
    let sy = p[1] * scale[1];
    let sz = p[2] * scale[2];
    let (s, c) = rot_y.sin_cos();
    [sx * c + sz * s + pos[0], sy + pos[1], -sx * s + sz * c + pos[2]]
}

fn transform_nrm(n: [f32; 3], rot_y: f32) -> [f32; 3] {
    let (s, c) = rot_y.sin_cos();
    norm3([n[0] * c + n[2] * s, n[1], -n[0] * s + n[2] * c])
}

/// Builds the 3D XUMA RT Parity Scene (glossy floor plane + metallic gold cube + dielectric cyan cube)
/// matching the layout of `ParityScene` for direct visual comparison with rasterization.
pub fn build_rt_parity_scene() -> RtSceneGeometry {
    let mut blas_vertices = Vec::new();
    let mut triangles = Vec::new();

    let mut push_tri = |p0: [f32; 3],
                        p1: [f32; 3],
                        p2: [f32; 3],
                        n0: [f32; 3],
                        n1: [f32; 3],
                        n2: [f32; 3],
                        uv0: [f32; 2],
                        uv1: [f32; 2],
                        uv2: [f32; 2],
                        base_color: [f32; 4],
                        pbr_params: [f32; 4]| {
        blas_vertices.push(p0);
        blas_vertices.push(p1);
        blas_vertices.push(p2);
        triangles.push(GpuRtTri {
            v0: [p0[0], p0[1], p0[2], uv0[0]],
            v1: [p1[0], p1[1], p1[2], uv1[0]],
            v2: [p2[0], p2[1], p2[2], uv2[0]],
            n0: [n0[0], n0[1], n0[2], uv0[1]],
            n1: [n1[0], n1[1], n1[2], uv1[1]],
            n2: [n2[0], n2[1], n2[2], uv2[1]],
            base_color,
            pbr_params,
        });
    };

    // 1. Glossy checkerboard floor plane (y = 0, half-size = 6.0)
    let hs = 6.0f32;
    let n_up = [0.0, 1.0, 0.0];
    let floor_col = [0.88, 0.90, 0.96, 1.0];
    let floor_pbr = [0.15, 0.14, 0.42, 8.0]; // glossy mirror-like floor to showcase RT reflections & shadows!
    push_tri(
        [-hs, 0.0, -hs],
        [-hs, 0.0, hs],
        [hs, 0.0, hs],
        n_up,
        n_up,
        n_up,
        [0.0, 0.0],
        [0.0, 4.0],
        [4.0, 4.0],
        floor_col,
        floor_pbr,
    );
    push_tri(
        [-hs, 0.0, -hs],
        [hs, 0.0, hs],
        [hs, 0.0, -hs],
        n_up,
        n_up,
        n_up,
        [0.0, 0.0],
        [4.0, 4.0],
        [4.0, 0.0],
        floor_col,
        floor_pbr,
    );

    // Helper for 6-face unit cube transformed to world space
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 0.0, -1.0], [[-1.0, -1.0, -1.0], [-1.0, 1.0, -1.0], [1.0, 1.0, -1.0], [1.0, -1.0, -1.0]]),
        ([0.0, 0.0, 1.0], [[1.0, -1.0, 1.0], [1.0, 1.0, 1.0], [-1.0, 1.0, 1.0], [-1.0, -1.0, 1.0]]),
        ([-1.0, 0.0, 0.0], [[-1.0, -1.0, 1.0], [-1.0, 1.0, 1.0], [-1.0, 1.0, -1.0], [-1.0, -1.0, -1.0]]),
        ([1.0, 0.0, 0.0], [[1.0, -1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 1.0, 1.0], [1.0, -1.0, 1.0]]),
        ([0.0, 1.0, 0.0], [[-1.0, 1.0, -1.0], [-1.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, -1.0]]),
        ([0.0, -1.0, 0.0], [[-1.0, -1.0, 1.0], [-1.0, -1.0, -1.0], [1.0, -1.0, -1.0], [1.0, -1.0, 1.0]]),
    ];
    let uvs = [[0.0, 1.0], [0.0, 0.0], [1.0, 0.0], [1.0, 1.0]];

    // 2. Metallic gold cube (left) — strong RT reflections!
    let cubes: [([f32; 3], f32, [f32; 3], [f32; 4], [f32; 4]); 2] = [
        (
            [-1.15, 0.75, 0.0],
            0.55,
            [0.75, 0.75, 0.75],
            [0.95, 0.78, 0.36, 1.0],
            [0.92, 0.12, 0.78, 4.0],
        ),
        // 3. Dielectric cyan cube (right)
        (
            [1.15, 0.65, 0.3],
            -0.45,
            [0.65, 0.65, 0.65],
            [0.20, 0.72, 0.95, 1.0],
            [0.05, 0.55, 0.12, 4.0],
        ),
    ];

    for (pos, rot_y, scale, col, pbr) in cubes {
        for (n, corners) in faces {
            let wn = transform_nrm(n, rot_y);
            let p = [
                transform_pos(corners[0], pos, rot_y, scale),
                transform_pos(corners[1], pos, rot_y, scale),
                transform_pos(corners[2], pos, rot_y, scale),
                transform_pos(corners[3], pos, rot_y, scale),
            ];
            push_tri(p[0], p[1], p[2], wn, wn, wn, uvs[0], uvs[1], uvs[2], col, pbr);
            push_tri(p[0], p[2], p[3], wn, wn, wn, uvs[0], uvs[2], uvs[3], col, pbr);
        }
    }

    RtSceneGeometry {
        blas_vertices,
        triangles,
    }
}

/// Converts linear RGB `[0..1]` radiance buffer to sRGB-encoded `RGBA8` pixels.
pub fn radiance_to_rgba8(radiance: &[[f32; 3]]) -> Vec<[u8; 4]> {
    radiance
        .iter()
        .map(|c| {
            let enc = |v: f32| -> u8 {
                let x = v.clamp(0.0, 1.0).powf(1.0 / 2.2);
                (x * 255.0 + 0.5) as u8
            };
            [enc(c[0]), enc(c[1]), enc(c[2]), 255]
        })
        .collect()
}
