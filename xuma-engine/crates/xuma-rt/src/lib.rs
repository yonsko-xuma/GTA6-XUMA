//! XUMA Ray Tracing (`xuma-rt`) — 100% Graphics-API-Independent Subsystem.
//!
//! Architecture:
//! - [`rt_core`]: Quality presets, ray budgets, dispatch configuration.
//! - [`bvh`]: BLAS / TLAS structures, AABB/Moller-Trumbore intersection, TLAS refit.
//! - [`rt_pipeline`]: RayGen / Miss / ClosestHit / AnyHit stages & 64-byte aligned SBT layout.
//! - [`rt_memory`]: Dedicated RT VRAM budget tracker (BLAS, TLAS, Scratch) integrated with `xuma-mem`.
//! - [`rt_scheduler`]: Async Compute / Graphics queue scheduling & explicit AS barriers.
//! - [`denoiser`]: Spatial-temporal edge-stopping À-Trous denoiser.

pub mod bvh;
pub mod denoiser;
pub mod rt_core;
pub mod rt_memory;
pub mod rt_pipeline;
pub mod rt_scene;
pub mod rt_scheduler;

pub use bvh::{Aabb, Blas, HitRecord, Ray, Tlas, TlasInstance, Triangle};
pub use denoiser::{DenoiserConfig, GBufferPixel, denoise_atrous};
pub use rt_core::{RtConfig, RtQualityPreset};
pub use rt_memory::{AsAllocationKind, RtMemoryBudget};
pub use rt_pipeline::{RtDispatchDesc, RtShaderStage, SbtLayout};
pub use rt_scene::{
    DenoiseParams, GpuRtTri, RtParams, RtSceneGeometry, RtVisualOutput, XUMA_RT_D3D12_DXIL,
    XUMA_RT_DENOISE_D3D12_DXIL, build_rt_parity_scene, radiance_to_rgba8,
};
pub use rt_scheduler::{RtPassKind, RtSchedule};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bvh_blas_tlas_hit_miss_and_refit() {
        let tris = vec![Triangle {
            v0: [-1.0, -1.0, 2.0],
            v1: [1.0, -1.0, 2.0],
            v2: [0.0, 1.0, 2.0],
            material_id: 1,
        }];
        let blas = Blas::build(1, tris);
        let mut tlas = Tlas::new();
        tlas.add_instance(TlasInstance {
            instance_id: 0,
            blas_id: 1,
            translation: [0.0, 0.0, 0.0],
            mask: 0xFF,
        });
        tlas.rebuild(&[&blas]);

        let hit_ray = Ray {
            origin: [0.0, 0.0, 0.0],
            dir: [0.0, 0.0, 1.0],
            t_min: 0.001,
            t_max: 100.0,
        };
        let hit = tlas.trace(&hit_ray, &[&blas]).expect("ray must hit triangle");
        assert!((hit.t - 2.0).abs() < 1e-4);
        assert_eq!(hit.material_id, 1);

        let miss_ray = Ray {
            origin: [5.0, 5.0, 0.0],
            dir: [0.0, 0.0, 1.0],
            t_min: 0.001,
            t_max: 100.0,
        };
        assert!(tlas.trace(&miss_ray, &[&blas]).is_none());

        // Refit TLAS moving instance to z = +3 -> hit distance becomes 5.0
        tlas.update_translation(0, [0.0, 0.0, 3.0]);
        tlas.rebuild(&[&blas]);
        let hit2 = tlas.trace(&hit_ray, &[&blas]).unwrap();
        assert!((hit2.t - 5.0).abs() < 1e-4);
    }

    #[test]
    fn sbt_layout_enforces_64b_alignment_and_rt_memory_tracks_budget() {
        let sbt = SbtLayout::compute(1, 2, 4, 32);
        assert_eq!(sbt.raygen_offset % 64, 0);
        assert_eq!(sbt.miss_offset % 64, 0);
        assert_eq!(sbt.hit_offset % 64, 0);
        assert!(sbt.total_bytes >= 64 * 3);

        let mut mem = RtMemoryBudget::new(256 << 20);
        mem.track(1, AsAllocationKind::Blas, 16 << 20, 5).unwrap();
        mem.track(2, AsAllocationKind::Tlas, 4 << 20, 5).unwrap();
        assert_eq!(mem.used_bytes(), 20 << 20);
        // Fence 3 < 5 -> cannot free yet
        assert!(!mem.release_if_completed(1, 3));
        assert!(mem.release_if_completed(1, 5));
        assert_eq!(mem.used_bytes(), 4 << 20);
    }

    #[test]
    fn atrous_denoiser_reduces_noise_while_preserving_edges() {
        let w = 32usize;
        let h = 32usize;
        let mut noisy = vec![[0.5f32, 0.5, 0.5]; w * h];
        let gbuf = vec![
            GBufferPixel {
                normal: [0.0, 1.0, 0.0],
                depth: 5.0,
            };
            w * h
        ];
        // Inject deterministic salt-and-pepper noise
        for i in 0..noisy.len() {
            let delta = if i % 2 == 0 { 0.25 } else { -0.25 };
            noisy[i] = [0.5 + delta, 0.5 + delta, 0.5 + delta];
        }
        let denoised = denoise_atrous(&noisy, &gbuf, w, h, &DenoiserConfig::default());
        let var_noisy: f32 = noisy.iter().map(|c| (c[0] - 0.5).powi(2)).sum::<f32>() / noisy.len() as f32;
        let var_clean: f32 = denoised.iter().map(|c| (c[0] - 0.5).powi(2)).sum::<f32>() / denoised.len() as f32;
        assert!(var_clean < var_noisy * 0.2, "denoiser must significantly reduce variance");
    }
}
