//! Shared 3D scene geometry, camera/projection math, PBR uniform block,
//! and mipmapped texture generators used identically by D3D12 and Vulkan.

use xuma_hal::{MeshData, Vertex};

use crate::{RgbaImage, generate_normal_sphere, generate_uv_checker};

/// 256-byte aligned per-draw uniform buffer shared identically by D3D12 HLSL and Vulkan SPIR-V.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DrawUniforms {
    pub mvp: [[f32; 4]; 4],
    pub model: [[f32; 4]; 4],
    pub cam_pos: [f32; 4],
    pub light_dir: [f32; 4],
    pub base_color: [f32; 4],
    /// `(metallic, roughness, alpha, use_normal_map)`
    pub pbr_params: [f32; 4],
    pub _pad: [[f32; 4]; 4],
}
const _: () = assert!(size_of::<DrawUniforms>() == 256);

/// Single renderable object in the parity scene.
#[derive(Clone, Debug)]
pub struct SceneObject {
    pub name: &'static str,
    pub mesh_index: usize,
    pub position: [f32; 3],
    pub rotation_y: f32,
    pub scale: [f32; 3],
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub alpha_blend: bool,
    pub use_normal_map: bool,
}

/// Complete CPU-side 3D parity scene (cube + plane + dielectric cube + transparent panel + 9-mip textures).
pub struct ParityScene {
    pub meshes: Vec<MeshData>,
    pub objects: Vec<SceneObject>,
    pub albedo_mips: Vec<RgbaImage>,
    pub normal_mips: Vec<RgbaImage>,
}

impl ParityScene {
    pub fn build() -> Self {
        let plane = build_plane_mesh(6.0, 4.0);
        let cube = build_cube_mesh(1.0);
        let glass = build_quad_mesh(1.8, 1.4);

        let objects = vec![
            SceneObject {
                name: "floor_plane",
                mesh_index: 0,
                position: [0.0, 0.0, 0.0],
                rotation_y: 0.0,
                scale: [1.0, 1.0, 1.0],
                base_color: [0.95, 0.95, 0.98, 1.0],
                metallic: 0.05,
                roughness: 0.55,
                alpha_blend: false,
                use_normal_map: true,
            },
            SceneObject {
                name: "metallic_cube",
                mesh_index: 1,
                position: [-1.15, 0.75, 0.0],
                rotation_y: 0.55,
                scale: [0.75, 0.75, 0.75],
                base_color: [0.92, 0.78, 0.42, 1.0], // gold-like metal
                metallic: 0.90,
                roughness: 0.20,
                alpha_blend: false,
                use_normal_map: true,
            },
            SceneObject {
                name: "dielectric_cube",
                mesh_index: 1,
                position: [1.15, 0.65, 0.3],
                rotation_y: -0.45,
                scale: [0.65, 0.65, 0.65],
                base_color: [0.22, 0.68, 0.92, 1.0], // dielectric ceramic
                metallic: 0.0,
                roughness: 0.65,
                alpha_blend: false,
                use_normal_map: true,
            },
            SceneObject {
                name: "transparent_glass",
                mesh_index: 2,
                position: [0.0, 0.95, -1.35],
                rotation_y: 0.0,
                scale: [1.0, 1.0, 1.0],
                base_color: [0.35, 0.85, 0.95, 0.42],
                metallic: 0.1,
                roughness: 0.15,
                alpha_blend: true,
                use_normal_map: false,
            },
        ];

        let albedo_mips = build_mip_chain(generate_uv_checker(256, 256, 32));
        let normal_mips = build_mip_chain(generate_normal_sphere(256, 256));

        Self {
            meshes: vec![plane, cube, glass],
            objects,
            albedo_mips,
            normal_mips,
        }
    }
}

/// Generates a full box-filtered mipmap chain down to 1x1.
pub fn build_mip_chain(base: RgbaImage) -> Vec<RgbaImage> {
    let mut mips = vec![base];
    while let Some(prev) = mips.last() {
        if prev.width == 1 && prev.height == 1 {
            break;
        }
        let nw = (prev.width / 2).max(1);
        let nh = (prev.height / 2).max(1);
        let mut next = RgbaImage::new(nw, nh);
        for y in 0..nh {
            for x in 0..nw {
                let sx = (x * 2).min(prev.width - 1);
                let sy = (y * 2).min(prev.height - 1);
                let sx1 = (sx + 1).min(prev.width - 1);
                let sy1 = (sy + 1).min(prev.height - 1);
                let p00 = prev.pixels[(sy * prev.width + sx) as usize];
                let p10 = prev.pixels[(sy * prev.width + sx1) as usize];
                let p01 = prev.pixels[(sy1 * prev.width + sx) as usize];
                let p11 = prev.pixels[(sy1 * prev.width + sx1) as usize];
                let mut out = [0u8; 4];
                for c in 0..4 {
                    out[c] = ((p00[c] as u32 + p10[c] as u32 + p01[c] as u32 + p11[c] as u32) / 4)
                        as u8;
                }
                next.pixels[(y * nw + x) as usize] = out;
            }
        }
        mips.push(next);
    }
    mips
}

pub fn build_plane_mesh(half_extent: f32, uv_repeat: f32) -> MeshData {
    let s = half_extent;
    let u = uv_repeat;
    let vertices = vec![
        Vertex { position: [-s, 0.0, -s], normal: [0.0, 1.0, 0.0], uv: [0.0, u], tangent: [1.0, 0.0, 0.0, 1.0] },
        Vertex { position: [ s, 0.0, -s], normal: [0.0, 1.0, 0.0], uv: [u, u],   tangent: [1.0, 0.0, 0.0, 1.0] },
        Vertex { position: [ s, 0.0,  s], normal: [0.0, 1.0, 0.0], uv: [u, 0.0], tangent: [1.0, 0.0, 0.0, 1.0] },
        Vertex { position: [-s, 0.0,  s], normal: [0.0, 1.0, 0.0], uv: [0.0, 0.0], tangent: [1.0, 0.0, 0.0, 1.0] },
    ];
    let indices = vec![0, 2, 1, 0, 3, 2];
    MeshData { vertices, indices }
}

pub fn build_quad_mesh(half_w: f32, half_h: f32) -> MeshData {
    let vertices = vec![
        Vertex { position: [-half_w, -half_h, 0.0], normal: [0.0, 0.0, -1.0], uv: [0.0, 1.0], tangent: [1.0, 0.0, 0.0, 1.0] },
        Vertex { position: [ half_w, -half_h, 0.0], normal: [0.0, 0.0, -1.0], uv: [1.0, 1.0], tangent: [1.0, 0.0, 0.0, 1.0] },
        Vertex { position: [ half_w,  half_h, 0.0], normal: [0.0, 0.0, -1.0], uv: [1.0, 0.0], tangent: [1.0, 0.0, 0.0, 1.0] },
        Vertex { position: [-half_w,  half_h, 0.0], normal: [0.0, 0.0, -1.0], uv: [0.0, 0.0], tangent: [1.0, 0.0, 0.0, 1.0] },
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    MeshData { vertices, indices }
}

pub fn build_cube_mesh(half: f32) -> MeshData {
    let s = half;
    let faces: [([f32; 3], [f32; 4], [[f32; 3]; 4]); 6] = [
        // Front (-Z)
        ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0, 1.0], [[-s, -s, -s], [s, -s, -s], [s, s, -s], [-s, s, -s]]),
        // Back (+Z)
        ([0.0, 0.0,  1.0], [-1.0, 0.0, 0.0, 1.0], [[s, -s, s], [-s, -s, s], [-s, s, s], [s, s, s]]),
        // Left (-X)
        ([-1.0, 0.0, 0.0], [0.0, 0.0, -1.0, 1.0], [[-s, -s, s], [-s, -s, -s], [-s, s, -s], [-s, s, s]]),
        // Right (+X)
        ([ 1.0, 0.0, 0.0], [0.0, 0.0,  1.0, 1.0], [[s, -s, -s], [s, -s, s], [s, s, s], [s, s, -s]]),
        // Top (+Y)
        ([0.0,  1.0, 0.0], [1.0, 0.0, 0.0, 1.0], [[-s, s, -s], [s, s, -s], [s, s, s], [-s, s, s]]),
        // Bottom (-Y)
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0, 1.0], [[-s, -s, s], [s, -s, s], [s, -s, -s], [-s, -s, -s]]),
    ];
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (n, t, corners) in faces {
        let base = vertices.len() as u32;
        for i in 0..4 {
            vertices.push(Vertex {
                position: corners[i],
                normal: n,
                uv: uvs[i],
                tangent: t,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    MeshData { vertices, indices }
}

/// Column-major 4x4 matrix multiplication `a * b`.
pub fn mat4_mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] = a[0][r] * b[c][0]
                + a[1][r] * b[c][1]
                + a[2][r] * b[c][2]
                + a[3][r] * b[c][3];
        }
    }
    out
}

/// Left-handed [0, 1] depth perspective projection (shared by D3D12 and Vulkan).
pub fn mat4_perspective_lh_zo(fov_y: f32, aspect: f32, near: f32, far: f32) -> [[f32; 4]; 4] {
    let f = 1.0 / (fov_y * 0.5).tan();
    let nf = far / (far - near);
    [
        [f / aspect.max(0.01), 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, nf, 1.0],
        [0.0, 0.0, -near * nf, 0.0],
    ]
}

/// Left-handed look-at view matrix.
pub fn mat4_look_at_lh(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = norm3([target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]]);
    let r = norm3(cross3(up, f));
    let u = cross3(f, r);
    [
        [r[0], u[0], f[0], 0.0],
        [r[1], u[1], f[1], 0.0],
        [r[2], u[2], f[2], 0.0],
        [-dot3(r, eye), -dot3(u, eye), -dot3(f, eye), 1.0],
    ]
}

/// Model matrix: Translate * RotateY * Scale (column-major).
pub fn mat4_trs_y(pos: [f32; 3], rot_y: f32, scale: [f32; 3]) -> [[f32; 4]; 4] {
    let (s, c) = rot_y.sin_cos();
    [
        [c * scale[0], 0.0, -s * scale[0], 0.0],
        [0.0, scale[1], 0.0, 0.0],
        [s * scale[2], 0.0, c * scale[2], 0.0],
        [pos[0], pos[1], pos[2], 1.0],
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = dot3(v, v).sqrt().max(1e-8);
    [v[0] / l, v[1] / l, v[2] / l]
}
