//! XUMA RT Core configuration & quality presets.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RtQualityPreset {
    Off,
    Low,
    Medium,
    High,
    Reference,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RtConfig {
    pub preset: RtQualityPreset,
    pub resolution_scale: f32,
    pub samples_per_pixel: u32,
    pub max_bounces: u32,
    pub enable_shadows: bool,
    pub enable_reflections: bool,
    pub enable_denoiser: bool,
    pub max_rt_vram_mb: u64,
}

impl RtConfig {
    pub fn from_preset(preset: RtQualityPreset) -> Self {
        match preset {
            RtQualityPreset::Off => Self {
                preset,
                resolution_scale: 0.0,
                samples_per_pixel: 0,
                max_bounces: 0,
                enable_shadows: false,
                enable_reflections: false,
                enable_denoiser: false,
                max_rt_vram_mb: 0,
            },
            RtQualityPreset::Low => Self {
                preset,
                resolution_scale: 0.5,
                samples_per_pixel: 1,
                max_bounces: 1,
                enable_shadows: true,
                enable_reflections: false,
                enable_denoiser: true,
                max_rt_vram_mb: 256,
            },
            RtQualityPreset::Medium => Self {
                preset,
                resolution_scale: 0.75,
                samples_per_pixel: 1,
                max_bounces: 1,
                enable_shadows: true,
                enable_reflections: true,
                enable_denoiser: true,
                max_rt_vram_mb: 512,
            },
            RtQualityPreset::High => Self {
                preset,
                resolution_scale: 1.0,
                samples_per_pixel: 2,
                max_bounces: 2,
                enable_shadows: true,
                enable_reflections: true,
                enable_denoiser: true,
                max_rt_vram_mb: 768,
            },
            RtQualityPreset::Reference => Self {
                preset,
                resolution_scale: 1.0,
                samples_per_pixel: 16,
                max_bounces: 3,
                enable_shadows: true,
                enable_reflections: true,
                enable_denoiser: false,
                max_rt_vram_mb: 1024,
            },
        }
    }
}
