//! XUMA Denoiser — Edge-stopping À-Trous spatial wavelet filter.

use crate::bvh::dot3;

#[derive(Clone, Copy, Debug)]
pub struct GBufferPixel {
    pub normal: [f32; 3],
    pub depth: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct DenoiserConfig {
    pub iterations: u32,
    pub sigma_color: f32,
    pub sigma_normal: f32,
    pub sigma_depth: f32,
}

impl Default for DenoiserConfig {
    fn default() -> Self {
        Self {
            iterations: 3,
            sigma_color: 1.0,
            sigma_normal: 32.0,
            sigma_depth: 0.5,
        }
    }
}

/// 5x5 À-Trous edge-stopping wavelet denoiser guided by G-Buffer normals and depth.
pub fn denoise_atrous(
    input: &[[f32; 3]],
    gbuf: &[GBufferPixel],
    width: usize,
    height: usize,
    cfg: &DenoiserConfig,
) -> Vec<[f32; 3]> {
    const KERNEL: [f32; 3] = [1.0, 2.0 / 3.0, 1.0 / 6.0];
    let mut src = input.to_vec();
    let mut dst = vec![[0.0f32; 3]; width * height];

    for iter in 0..cfg.iterations.max(1) {
        let step = 1isize << iter;
        for y in 0..height {
            for x in 0..width {
                let idx = y * width + x;
                let c_p = src[idx];
                let g_p = gbuf[idx];
                // Preserve sky/background pixels (zero geometric normal / far plane) untouched
                if g_p.depth >= 99.0 || dot3(g_p.normal, g_p.normal) < 0.01 {
                    dst[idx] = c_p;
                    continue;
                }

                let mut sum = [0.0f32; 3];
                let mut w_sum = 0.0f32;

                for dy in -2isize..=2 {
                    let ny = (y as isize + dy * step).clamp(0, (height - 1) as isize) as usize;
                    let ky = KERNEL[dy.unsigned_abs()];
                    for dx in -2isize..=2 {
                        let nx = (x as isize + dx * step).clamp(0, (width - 1) as isize) as usize;
                        let kx = KERNEL[dx.unsigned_abs()];
                        let nidx = ny * width + nx;
                        let c_q = src[nidx];
                        let g_q = gbuf[nidx];

                        let dc = [c_p[0] - c_q[0], c_p[1] - c_q[1], c_p[2] - c_q[2]];
                        let d_col = dot3(dc, dc);
                        let w_col = (-d_col / (cfg.sigma_color * cfg.sigma_color).max(1e-5)).exp();

                        let n_dot = dot3(g_p.normal, g_q.normal).clamp(0.0, 1.0);
                        let w_norm = n_dot.powf(cfg.sigma_normal);

                        let d_depth = (g_p.depth - g_q.depth).abs();
                        let w_depth = (-d_depth / cfg.sigma_depth.max(1e-4)).exp();

                        let w = kx * ky * w_col * w_norm * w_depth;
                        sum[0] += c_q[0] * w;
                        sum[1] += c_q[1] * w;
                        sum[2] += c_q[2] * w;
                        w_sum += w;
                    }
                }

                let inv = if w_sum > 1e-6 { 1.0 / w_sum } else { 1.0 };
                dst[idx] = [sum[0] * inv, sum[1] * inv, sum[2] * inv];
            }
        }
        std::mem::swap(&mut src, &mut dst);
    }
    src
}
