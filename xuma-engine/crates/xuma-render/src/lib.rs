//! XUMA Render & Visual Integrity Layer (`xuma-render`).
//!
//! 100% independent of D3D12 and Vulkan. Provides the formal correctness checks
//! required before Ray Tracing:
//! - Pixel formats & color-space enforcement (`Linear` vs `Srgb`)
//! - BC5/RG8 tangent-space normal Z-reconstruction (NaN-free, unit length)
//! - Exact mip-chain dimensions & RowPitch alignment (256 B D3D12 / 16 B Vulkan)
//! - Per-subresource state & memory-barrier hazard tracker
//! - Deterministic visual calibration images, PPM export, PSNR (dB) and SSIM metrics

pub mod scene;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorSpace {
    Linear,
    Srgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PixelFormat {
    Rgba8Unorm,
    Rgba8Srgb,
    Rgba16Float,
    R11G11B10Float,
    Bc1Unorm,
    Bc1Srgb,
    Bc5Unorm,
    Bc7Unorm,
    Bc7Srgb,
    D32Float,
}

impl PixelFormat {
    pub fn color_space(self) -> ColorSpace {
        match self {
            Self::Rgba8Srgb | Self::Bc1Srgb | Self::Bc7Srgb => ColorSpace::Srgb,
            _ => ColorSpace::Linear,
        }
    }

    /// `(block_width_texels, block_height_texels, bytes_per_block)`
    pub fn block_layout(self) -> (u32, u32, u32) {
        match self {
            Self::Rgba8Unorm | Self::Rgba8Srgb | Self::R11G11B10Float | Self::D32Float => (1, 1, 4),
            Self::Rgba16Float => (1, 1, 8),
            Self::Bc1Unorm | Self::Bc1Srgb => (4, 4, 8),
            Self::Bc5Unorm | Self::Bc7Unorm | Self::Bc7Srgb => (4, 4, 16),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaterialChannel {
    Albedo,
    NormalMap,
    RoughnessMetallic,
    Emissive,
    Ui,
    Depth,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum VisualError {
    #[error("invalid format {format:?} for channel {channel:?}: {reason}")]
    FormatMismatch {
        channel: MaterialChannel,
        format: PixelFormat,
        reason: &'static str,
    },
    #[error("barrier hazard on resource {resource_id} subresource {subresource}: {reason}")]
    BarrierHazard {
        resource_id: u64,
        subresource: u32,
        reason: &'static str,
    },
}

/// Validates material-to-format color space compatibility (prevents washed-out normals or broken sRGB).
pub fn validate_material_format(
    channel: MaterialChannel,
    format: PixelFormat,
) -> Result<(), VisualError> {
    match channel {
        MaterialChannel::NormalMap => {
            if format.color_space() != ColorSpace::Linear {
                return Err(VisualError::FormatMismatch {
                    channel,
                    format,
                    reason: "normal maps MUST use Linear format (never sRGB)",
                });
            }
        }
        MaterialChannel::RoughnessMetallic => {
            if format.color_space() != ColorSpace::Linear {
                return Err(VisualError::FormatMismatch {
                    channel,
                    format,
                    reason: "roughness/metallic maps MUST use Linear format",
                });
            }
        }
        MaterialChannel::Depth => {
            if format != PixelFormat::D32Float {
                return Err(VisualError::FormatMismatch {
                    channel,
                    format,
                    reason: "depth buffer requires a depth format",
                });
            }
        }
        MaterialChannel::Albedo | MaterialChannel::Ui | MaterialChannel::Emissive => {}
    }
    Ok(())
}

/// Exact IEC 61966-2-1 sRGB -> Linear conversion.
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Exact IEC 61966-2-1 Linear -> sRGB conversion.
pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Reconstructs tangent-space normal `(x, y, z)` from 2-channel BC5/RG8 `[0, 1]` samples.
/// Guards against NaN and denormals when `x^2 + y^2 > 1.0` due to block compression error.
pub fn reconstruct_normal_bc5(u_x: f32, u_y: f32) -> [f32; 3] {
    let nx = (u_x.clamp(0.0, 1.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
    let ny = (u_y.clamp(0.0, 1.0) * 2.0 - 1.0).clamp(-1.0, 1.0);
    let z2 = (1.0 - nx * nx - ny * ny).max(0.0);
    let nz = z2.sqrt();
    let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
    [nx / len, ny / len, nz / len]
}

/// Planned layout for a single mip level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MipLevelLayout {
    pub mip: u32,
    pub width: u32,
    pub height: u32,
    pub row_pitch_bytes: u64,
    pub rows: u32,
    pub byte_offset: u64,
    pub byte_size: u64,
}

/// Full mip-chain layout with exact backend RowPitch alignment (256 B D3D12, 16 B Vulkan).
#[derive(Clone, Debug)]
pub struct MipChainPlan {
    pub format: PixelFormat,
    pub levels: Vec<MipLevelLayout>,
    pub total_bytes: u64,
}

impl MipChainPlan {
    pub fn build(
        width: u32,
        height: u32,
        format: PixelFormat,
        mip_levels: u32,
        row_pitch_align: u64,
        subresource_align: u64,
    ) -> Self {
        let (bw, bh, bpb) = format.block_layout();
        let row_align = row_pitch_align.max(1);
        let sub_align = subresource_align.max(1);

        let mut levels = Vec::with_capacity(mip_levels as usize);
        let mut offset = 0u64;

        for mip in 0..mip_levels.max(1) {
            let mw = (width >> mip).max(1);
            let mh = (height >> mip).max(1);
            let blocks_x = mw.div_ceil(bw) as u64;
            let blocks_y = mh.div_ceil(bh);
            let unaligned_pitch = blocks_x * (bpb as u64);
            let row_pitch_bytes = align_up(unaligned_pitch, row_align);
            let byte_size = row_pitch_bytes * (blocks_y as u64);
            offset = align_up(offset, sub_align);

            levels.push(MipLevelLayout {
                mip,
                width: mw,
                height: mh,
                row_pitch_bytes,
                rows: blocks_y,
                byte_offset: offset,
                byte_size,
            });
            offset += byte_size;
        }

        Self {
            format,
            levels,
            total_bytes: offset,
        }
    }
}

fn align_up(v: u64, align: u64) -> u64 {
    let rem = v % align;
    if rem == 0 { v } else { v + (align - rem) }
}

/// Explicit subresource layout/state for barrier validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceState {
    Undefined,
    CopySrc,
    CopyDst,
    ShaderReadOnly,
    UnorderedAccess,
    RenderTarget,
    DepthWrite,
}

/// Tracks per-subresource states and catches missing memory barriers or read-before-write hazards.
#[derive(Default)]
pub struct BarrierTracker {
    states: HashMap<(u64, u32), ResourceState>,
}

impl BarrierTracker {
    pub fn register(&mut self, resource_id: u64, subresources: u32, initial: ResourceState) {
        for s in 0..subresources.max(1) {
            self.states.insert((resource_id, s), initial);
        }
    }

    pub fn transition(
        &mut self,
        resource_id: u64,
        subresource: u32,
        expected_before: ResourceState,
        after: ResourceState,
    ) -> Result<(), VisualError> {
        let cur = self
            .states
            .get(&(resource_id, subresource))
            .copied()
            .unwrap_or(ResourceState::Undefined);
        if cur != expected_before {
            return Err(VisualError::BarrierHazard {
                resource_id,
                subresource,
                reason: "subresource state mismatch before barrier transition",
            });
        }
        self.states.insert((resource_id, subresource), after);
        Ok(())
    }

    /// Verifies that a subresource is in a valid readable state (not Undefined or mid-CopyDst).
    pub fn assert_readable(&self, resource_id: u64, subresource: u32) -> Result<(), VisualError> {
        match self.states.get(&(resource_id, subresource)).copied() {
            Some(ResourceState::ShaderReadOnly | ResourceState::CopySrc) => Ok(()),
            _ => Err(VisualError::BarrierHazard {
                resource_id,
                subresource,
                reason: "attempted shader/copy read without transitioning from write/undefined state",
            }),
        }
    }
}

/// Simple RGBA8 image buffer for deterministic visual calibration & PSNR/SSIM verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[u8; 4]>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0, 0, 0, 255]; (width as usize) * (height as usize)],
        }
    }

    pub fn to_packed_u32(&self) -> Vec<u32> {
        self.pixels
            .iter()
            .map(|p| u32::from_le_bytes(*p))
            .collect()
    }

    pub fn from_packed_u32(width: u32, height: u32, data: &[u32]) -> Self {
        assert_eq!(data.len(), (width as usize) * (height as usize));
        Self {
            width,
            height,
            pixels: data.iter().map(|&v| v.to_le_bytes()).collect(),
        }
    }

    /// Writes a binary PPM (P6) image for visual inspection.
    pub fn write_ppm(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        let mut f = File::create(path)?;
        write!(f, "P6\n{} {}\n255\n", self.width, self.height)?;
        let mut rgb = Vec::with_capacity(self.pixels.len() * 3);
        for p in &self.pixels {
            rgb.push(p[0]);
            rgb.push(p[1]);
            rgb.push(p[2]);
        }
        f.write_all(&rgb)?;
        Ok(())
    }
}

/// Peak Signal-to-Noise Ratio in dB (`f64::INFINITY` when images are byte-for-byte identical).
pub fn psnr_db(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!(a.width, b.width);
    assert_eq!(a.height, b.height);
    let mut mse = 0.0f64;
    let count = (a.pixels.len() * 3) as f64;
    for (pa, pb) in a.pixels.iter().zip(b.pixels.iter()) {
        for c in 0..3 {
            let d = (pa[c] as f64) - (pb[c] as f64);
            mse += d * d;
        }
    }
    mse /= count.max(1.0);
    if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * ((255.0 * 255.0) / mse).log10()
    }
}

/// Global luminance SSIM in `[0.0, 1.0]` (`1.0` for identical images).
pub fn ssim_luminance(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!(a.width, b.width);
    assert_eq!(a.height, b.height);
    let n = a.pixels.len().max(1) as f64;
    let lum = |p: [u8; 4]| 0.2126 * (p[0] as f64) + 0.7152 * (p[1] as f64) + 0.0722 * (p[2] as f64);

    let mu_a: f64 = a.pixels.iter().map(|&p| lum(p)).sum::<f64>() / n;
    let mu_b: f64 = b.pixels.iter().map(|&p| lum(p)).sum::<f64>() / n;

    let mut var_a = 0.0f64;
    let mut var_b = 0.0f64;
    let mut cov = 0.0f64;
    for (&pa, &pb) in a.pixels.iter().zip(b.pixels.iter()) {
        let da = lum(pa) - mu_a;
        let db = lum(pb) - mu_b;
        var_a += da * da;
        var_b += db * db;
        cov += da * db;
    }
    var_a /= n;
    var_b /= n;
    cov /= n;

    let c1 = (0.01 * 255.0_f64).powi(2);
    let c2 = (0.03 * 255.0_f64).powi(2);
    ((2.0 * mu_a * mu_b + c1) * (2.0 * cov + c2))
        / ((mu_a * mu_a + mu_b * mu_b + c1) * (var_a + var_b + c2))
}

/// Deterministic UV checkerboard calibration texture.
pub fn generate_uv_checker(width: u32, height: u32, cell: u32) -> RgbaImage {
    let mut img = RgbaImage::new(width, height);
    let cell = cell.max(1);
    for y in 0..height {
        for x in 0..width {
            let cx = (x / cell) & 1;
            let cy = (y / cell) & 1;
            let u = ((x as f32 / width as f32) * 255.0) as u8;
            let v = ((y as f32 / height as f32) * 255.0) as u8;
            let px = if cx ^ cy == 0 {
                [u, v, 220, 255]
            } else {
                [30, 34, 42, 255]
            };
            img.pixels[(y * width + x) as usize] = px;
        }
    }
    img
}

/// Deterministic tangent-space normal-map calibration sphere.
pub fn generate_normal_sphere(width: u32, height: u32) -> RgbaImage {
    let mut img = RgbaImage::new(width, height);
    let cx = width as f32 * 0.5;
    let cy = height as f32 * 0.5;
    let r = cx.min(cy) * 0.85;
    for y in 0..height {
        for x in 0..width {
            let dx = (x as f32 - cx) / r;
            let dy = (y as f32 - cy) / r;
            let n = if dx * dx + dy * dy <= 1.0 {
                reconstruct_normal_bc5(dx * 0.5 + 0.5, dy * 0.5 + 0.5)
            } else {
                [0.0, 0.0, 1.0]
            };
            img.pixels[(y * width + x) as usize] = [
                ((n[0] * 0.5 + 0.5) * 255.0) as u8,
                ((n[1] * 0.5 + 0.5) * 255.0) as u8,
                ((n[2] * 0.5 + 0.5) * 255.0) as u8,
                255,
            ];
        }
    }
    img
}

/// Deterministic sRGB vs Linear comparison ramp (top half linear, bottom half sRGB encoded).
pub fn generate_srgb_gradient(width: u32, height: u32) -> RgbaImage {
    let mut img = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let t = x as f32 / (width.saturating_sub(1).max(1) as f32);
            let val = if y < height / 2 {
                (t * 255.0).round() as u8
            } else {
                (linear_to_srgb(t) * 255.0).round() as u8
            };
            img.pixels[(y * width + x) as usize] = [val, val, val, 255];
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_maps_reject_srgb_and_reconstruct_unit_z() {
        assert!(validate_material_format(MaterialChannel::NormalMap, PixelFormat::Rgba8Srgb).is_err());
        assert!(validate_material_format(MaterialChannel::NormalMap, PixelFormat::Bc5Unorm).is_ok());

        // Extreme corner where x^2 + y^2 > 1.0 must never produce NaN
        let n = reconstruct_normal_bc5(1.0, 1.0);
        assert!(n.iter().all(|v| v.is_finite()));
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-4);
    }

    #[test]
    fn srgb_linear_roundtrip_is_accurate() {
        for i in 0..=255 {
            let s = i as f32 / 255.0;
            let lin = srgb_to_linear(s);
            let back = linear_to_srgb(lin);
            assert!((s - back).abs() < 1e-5);
        }
    }

    #[test]
    fn mip_chain_respects_d3d12_256b_and_vulkan_16b_pitch() {
        let d3d = MipChainPlan::build(1024, 1024, PixelFormat::Bc7Srgb, 11, 256, 512);
        assert_eq!(d3d.levels.len(), 11);
        assert!(d3d.levels.iter().all(|l| l.row_pitch_bytes % 256 == 0));
        assert_eq!(d3d.levels.last().unwrap().width, 1);

        let vk = MipChainPlan::build(1024, 1024, PixelFormat::Bc7Srgb, 11, 16, 16);
        assert!(vk.total_bytes < d3d.total_bytes);
    }

    #[test]
    fn barrier_tracker_catches_read_before_transition_hazard() {
        let mut bt = BarrierTracker::default();
        bt.register(42, 1, ResourceState::Undefined);
        assert!(bt.assert_readable(42, 0).is_err());
        bt.transition(42, 0, ResourceState::Undefined, ResourceState::CopyDst)
            .unwrap();
        assert!(bt.assert_readable(42, 0).is_err());
        bt.transition(42, 0, ResourceState::CopyDst, ResourceState::ShaderReadOnly)
            .unwrap();
        assert!(bt.assert_readable(42, 0).is_ok());
    }

    #[test]
    fn psnr_and_ssim_verify_exact_and_perturbed_images() {
        let a = generate_uv_checker(64, 64, 8);
        assert_eq!(psnr_db(&a, &a), f64::INFINITY);
        assert!((ssim_luminance(&a, &a) - 1.0).abs() < 1e-6);

        let mut b = a.clone();
        b.pixels[0][0] = b.pixels[0][0].saturating_add(10);
        assert!(psnr_db(&a, &b) > 45.0);
        assert!(ssim_luminance(&a, &b) > 0.995);
    }
}
