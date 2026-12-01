//! XUMA Independent Graphics Engine Core (`xuma-core`).
//!
//! 100% independent of DirectX 12, Vulkan, and any external graphics runtime.
//! Coordinates:
//! - [`HardwareProfile`] inspection (`xuma-hw`)
//! - [`AutoBackendSelector`] (compatibility + capabilities + measured benchmarks, never vendor-only)
//! - [`MemoryController`] (`xuma-mem`)
//! - [`FrameTimeRecorder`] & `[XUMA-UMA]` telemetry (`xuma-telemetry`)

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use xuma_hal::{
    BackendKind, BackendPreference, FramePresentReport, GfxRenderer, HalError, MemoryBudgetInfo,
};
use xuma_hw::HardwareProfile;
use xuma_mem::{BudgetSnapshot, MemoryController, MemoryPolicyMode};
use xuma_telemetry::{BackendBenchmarkEntry, FrameTimeRecorder, FrameTimeStats};

pub const ENGINE_VERSION: &str = "0.1.0";

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("no compatible graphics backend (D3D12 or Vulkan) detected on this hardware")]
    NoCompatibleBackend,
    #[error("requested backend {0:?} is not available on this hardware")]
    RequestedBackendUnavailable(BackendKind),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("benchmark cache parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("benchmark cache serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("hal error: {0}")]
    Hal(#[from] HalError),
}

/// Persistent local benchmark store (`xuma-bench-cache.toml`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BenchmarkCache {
    pub entries: Vec<BackendBenchmarkEntry>,
}

impl BenchmarkCache {
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), CoreError> {
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }

    pub fn latest_for(
        &self,
        backend: BackendKind,
        gpu_name: &str,
        engine_version: &str,
    ) -> Option<&BackendBenchmarkEntry> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.backend == backend && e.gpu_name == gpu_name && e.engine_version == engine_version)
    }
}

/// Selection constraints passed by the launcher or user configuration.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct SelectionConstraints {
    /// True if the user requires D3D12-specific features not yet parity-tested in Vulkan (e.g. Streamline DLSS FG).
    pub require_d3d12_streamline: bool,
    /// True if Vulkan backend implementation is active/enabled for rendering in this build.
    pub vulkan_backend_ready: bool,
}

/// Final backend selection verdict with explicit human-readable rationale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendSelectionDecision {
    pub preference: BackendPreference,
    pub selected: BackendKind,
    pub used_benchmark_cache: bool,
    pub benchmark_recommended: bool,
    pub reason: String,
}

/// Automatic & manual backend selector.
///
/// Invariant: NEVER selects a backend solely based on GPU vendor ID.
pub struct AutoBackendSelector;

impl AutoBackendSelector {
    pub fn select(
        profile: &HardwareProfile,
        preference: BackendPreference,
        cache: &BenchmarkCache,
        constraints: SelectionConstraints,
    ) -> Result<BackendSelectionDecision, CoreError> {
        let d3d_ok = profile.d3d12.available;
        let vk_ok = profile.vulkan.available && constraints.vulkan_backend_ready;

        // 1. Explicit manual overrides
        match preference {
            BackendPreference::D3D12 => {
                if !d3d_ok {
                    return Err(CoreError::RequestedBackendUnavailable(BackendKind::D3D12));
                }
                return Ok(BackendSelectionDecision {
                    preference,
                    selected: BackendKind::D3D12,
                    used_benchmark_cache: false,
                    benchmark_recommended: false,
                    reason: "Manual selection: D3D12".to_string(),
                });
            }
            BackendPreference::Vulkan => {
                if !profile.vulkan.available {
                    return Err(CoreError::RequestedBackendUnavailable(BackendKind::Vulkan));
                }
                return Ok(BackendSelectionDecision {
                    preference,
                    selected: BackendKind::Vulkan,
                    used_benchmark_cache: false,
                    benchmark_recommended: false,
                    reason: "Manual selection: VULKAN".to_string(),
                });
            }
            BackendPreference::Auto | BackendPreference::Custom => {}
        }

        // 2. Compatibility filter
        if !d3d_ok && !vk_ok {
            if profile.vulkan.available {
                return Ok(BackendSelectionDecision {
                    preference,
                    selected: BackendKind::Vulkan,
                    used_benchmark_cache: false,
                    benchmark_recommended: false,
                    reason: "Only Vulkan is available on this system".to_string(),
                });
            }
            return Err(CoreError::NoCompatibleBackend);
        }

        if d3d_ok && !vk_ok {
            let reason = if !profile.vulkan.available {
                "AUTO: selected D3D12 (Vulkan runtime/device unavailable)".to_string()
            } else {
                "AUTO: selected D3D12 (Vulkan hardware verified, rendering backend pending M4/M5 parity)".to_string()
            };
            return Ok(BackendSelectionDecision {
                preference,
                selected: BackendKind::D3D12,
                used_benchmark_cache: false,
                benchmark_recommended: false,
                reason,
            });
        }

        if vk_ok && !d3d_ok {
            return Ok(BackendSelectionDecision {
                preference,
                selected: BackendKind::Vulkan,
                used_benchmark_cache: false,
                benchmark_recommended: false,
                reason: "AUTO: selected VULKAN (D3D12 unavailable)".to_string(),
            });
        }

        // Both backends are available & ready.
        if constraints.require_d3d12_streamline {
            return Ok(BackendSelectionDecision {
                preference,
                selected: BackendKind::D3D12,
                used_benchmark_cache: false,
                benchmark_recommended: false,
                reason: "AUTO: selected D3D12 (Streamline DLSS/FG feature requirement active)".to_string(),
            });
        }

        // 3. Consult measured local benchmarks (p99 frametime + stutters).
        let gpu_name = &profile.d3d12.adapter_name;
        if let (Some(b_d3d), Some(b_vk)) = (
            cache.latest_for(BackendKind::D3D12, gpu_name, ENGINE_VERSION),
            cache.latest_for(BackendKind::Vulkan, gpu_name, ENGINE_VERSION),
        ) {
            // Lower score = better stability (p99 ms + 2ms penalty per stutter).
            let score_d3d =
                b_d3d.frame_stats.p99_ms + (b_d3d.frame_stats.stutter_count as f64) * 2.0;
            let score_vk = b_vk.frame_stats.p99_ms + (b_vk.frame_stats.stutter_count as f64) * 2.0;

            let (selected, reason) = if score_vk < score_d3d {
                (
                    BackendKind::Vulkan,
                    format!(
                        "AUTO: selected VULKAN via measured benchmark (p99={:.2}ms stutters={} vs D3D12 p99={:.2}ms stutters={})",
                        b_vk.frame_stats.p99_ms,
                        b_vk.frame_stats.stutter_count,
                        b_d3d.frame_stats.p99_ms,
                        b_d3d.frame_stats.stutter_count
                    ),
                )
            } else {
                (
                    BackendKind::D3D12,
                    format!(
                        "AUTO: selected D3D12 via measured benchmark (p99={:.2}ms stutters={} vs VULKAN p99={:.2}ms stutters={})",
                        b_d3d.frame_stats.p99_ms,
                        b_d3d.frame_stats.stutter_count,
                        b_vk.frame_stats.p99_ms,
                        b_vk.frame_stats.stutter_count
                    ),
                )
            };
            return Ok(BackendSelectionDecision {
                preference,
                selected,
                used_benchmark_cache: true,
                benchmark_recommended: false,
                reason,
            });
        }

        // 4. No local benchmark yet -> capability score (never vendor ID) + flag benchmark_recommended.
        let d3d_caps = profile.capabilities_for(BackendKind::D3D12);
        let vk_caps = profile.capabilities_for(BackendKind::Vulkan);
        let d3d_score = cap_score(&d3d_caps);
        let vk_score = cap_score(&vk_caps);

        let (selected, reason) = if vk_score > d3d_score {
            (
                BackendKind::Vulkan,
                format!(
                    "AUTO: provisional VULKAN (capability score {vk_score} > D3D12 {d3d_score}; run micro-benchmark to confirm)"
                ),
            )
        } else {
            (
                BackendKind::D3D12,
                format!(
                    "AUTO: provisional D3D12 (capability score {d3d_score} >= VULKAN {vk_score}; run micro-benchmark to confirm)"
                ),
            )
        };

        Ok(BackendSelectionDecision {
            preference,
            selected,
            used_benchmark_cache: false,
            benchmark_recommended: true,
            reason,
        })
    }
}

fn cap_score(c: &xuma_hal::GfxCapabilities) -> u32 {
    u32::from(c.gpu_upload_rebar) * 3
        + u32::from(c.async_transfer_queue) * 2
        + u32::from(c.async_compute_queue)
        + u32::from(c.sparse_resources) * 2
        + u32::from(c.timeline_sync)
        + u32::from(c.bindless_descriptors) * 2
}

/// Top-level backend-independent XUMA Engine facade.
pub struct XumaEngine {
    pub profile: HardwareProfile,
    pub decision: BackendSelectionDecision,
    pub memory: MemoryController,
    pub frametimes: FrameTimeRecorder,
    renderer: Option<Box<dyn GfxRenderer>>,
    frame_counter: u64,
}

impl XumaEngine {
    pub fn bootstrap(
        preference: BackendPreference,
        memory_mode: MemoryPolicyMode,
        cache: &BenchmarkCache,
        constraints: SelectionConstraints,
    ) -> Result<Self, CoreError> {
        let profile = HardwareProfile::detect();
        let decision = AutoBackendSelector::select(&profile, preference, cache, constraints)?;

        let caps = profile.capabilities_for(decision.selected);
        let initial_snap = BudgetSnapshot {
            local_budget_bytes: if profile.d3d12.local_budget_bytes > 0 {
                profile.d3d12.local_budget_bytes
            } else {
                caps.dedicated_vram_bytes
            },
            local_usage_bytes: profile.d3d12.local_usage_bytes,
            shared_budget_bytes: profile.d3d12.shared_sys_bytes,
            shared_usage_bytes: 0,
            process_ram_bytes: profile
                .memory
                .total_phys_bytes
                .saturating_sub(profile.memory.avail_phys_bytes),
            gpu_upload_supported: caps.gpu_upload_rebar,
            async_copy_supported: caps.async_transfer_queue,
        };

        tracing::info!(
            selected = decision.selected.as_str(),
            reason = %decision.reason,
            "[XUMA-AUTO] backend selected"
        );

        Ok(Self {
            profile,
            decision,
            memory: MemoryController::new(memory_mode, initial_snap),
            frametimes: FrameTimeRecorder::new(600),
            renderer: None,
            frame_counter: 0,
        })
    }

    /// Attaches a concrete backend renderer (`xuma-backend-d3d12` or `xuma-backend-vulkan`)
    /// through the API-agnostic [`GfxRenderer`] contract.
    pub fn attach_renderer(&mut self, renderer: Box<dyn GfxRenderer>) {
        self.renderer = Some(renderer);
    }

    pub fn active_backend(&self) -> BackendKind {
        self.renderer
            .as_ref()
            .map(|r| r.backend_kind())
            .unwrap_or(self.decision.selected)
    }

    pub fn active_gpu_name(&self) -> String {
        if let Some(r) = &self.renderer {
            return r.gpu_name().to_string();
        }
        if !self.profile.d3d12.adapter_name.is_empty() {
            self.profile.d3d12.adapter_name.clone()
        } else {
            self.profile.vulkan.device_name.clone()
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), CoreError> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        if let Some(r) = self.renderer.as_mut() {
            r.resize(width, height)?;
        }
        Ok(())
    }

    /// Presents one real GPU frame through the attached backend, updating live telemetry & budget.
    pub fn present_clear_frame(&mut self, clear_color: [f32; 4]) -> Result<FramePresentReport, CoreError> {
        let r = self
            .renderer
            .as_mut()
            .ok_or(CoreError::NoCompatibleBackend)?;
        let report = r.render_clear_frame(clear_color)?;
        self.frame_counter += 1;
        self.memory.current_frame = self.frame_counter;
        self.frametimes.push_ms(report.frame_time_ms);

        // Periodically refresh live VRAM budget from the active backend.
        if self.frame_counter.is_multiple_of(30)
            && let Ok(mem) = r.query_memory_budget()
        {
            let caps = self.profile.capabilities_for(r.backend_kind());
            self.memory.update_budget(BudgetSnapshot {
                local_budget_bytes: mem.local_budget_bytes,
                local_usage_bytes: mem.local_usage_bytes,
                shared_budget_bytes: mem.shared_budget_bytes,
                shared_usage_bytes: mem.shared_usage_bytes,
                process_ram_bytes: self
                    .profile
                    .memory
                    .total_phys_bytes
                    .saturating_sub(self.profile.memory.avail_phys_bytes),
                gpu_upload_supported: caps.gpu_upload_rebar,
                async_copy_supported: caps.async_transfer_queue,
            });
        }
        Ok(report)
    }

    pub fn query_live_memory(&self) -> Result<MemoryBudgetInfo, CoreError> {
        let r = self
            .renderer
            .as_ref()
            .ok_or(CoreError::NoCompatibleBackend)?;
        Ok(r.query_memory_budget()?)
    }

    pub fn frame_stats(&self) -> FrameTimeStats {
        self.frametimes.compute_stats()
    }

    /// Cleanly drains the GPU and drops the attached renderer before window destruction.
    pub fn shutdown(&mut self) -> Result<(), CoreError> {
        if let Some(mut r) = self.renderer.take() {
            r.wait_idle()?;
            drop(r);
        }
        Ok(())
    }
}

impl Drop for XumaEngine {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xuma_hw::{D3D12Profile, VulkanProfile};
    use xuma_telemetry::FrameTimeStats;

    fn dual_profile() -> HardwareProfile {
        HardwareProfile {
            d3d12: D3D12Profile {
                available: true,
                adapter_name: "Test GPU 8GB".into(),
                dedicated_vram_bytes: 8 << 30,
                gpu_upload_heap_supported: true,
                tiled_resources_tier: 3,
                ..Default::default()
            },
            vulkan: VulkanProfile {
                available: true,
                device_name: "Test GPU 8GB".into(),
                dedicated_vram_bytes: 8 << 30,
                rebar_heap_bytes: 8 << 30,
                dedicated_transfer_queues: 2,
                async_compute_queues: 1,
                ext_memory_budget: true,
                ext_timeline_semaphore: true,
                ext_descriptor_indexing: true,
                sparse_binding: true,
                sparse_residency_image_2d: true,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn auto_selector_prefers_measured_benchmark_winner() {
        let prof = dual_profile();
        let cache = BenchmarkCache {
            entries: vec![
                BackendBenchmarkEntry {
                    backend: BackendKind::D3D12,
                    gpu_name: "Test GPU 8GB".into(),
                    driver_version: "1.0".into(),
                    engine_version: ENGINE_VERSION.into(),
                    cpu_submit_ms: 4.0,
                    gpu_exec_ms: 14.0,
                    upload_ms: 2.0,
                    detile_ms: 1.5,
                    peak_vram_mb: 6200,
                    peak_ram_mb: 16000,
                    frame_stats: FrameTimeStats {
                        p99_ms: 22.0,
                        stutter_count: 3,
                        ..Default::default()
                    },
                },
                BackendBenchmarkEntry {
                    backend: BackendKind::Vulkan,
                    gpu_name: "Test GPU 8GB".into(),
                    driver_version: "1.0".into(),
                    engine_version: ENGINE_VERSION.into(),
                    cpu_submit_ms: 3.1,
                    gpu_exec_ms: 13.5,
                    upload_ms: 1.4,
                    detile_ms: 1.0,
                    peak_vram_mb: 5900,
                    peak_ram_mb: 15000,
                    frame_stats: FrameTimeStats {
                        p99_ms: 17.5,
                        stutter_count: 0,
                        ..Default::default()
                    },
                },
            ],
        };

        let decision = AutoBackendSelector::select(
            &prof,
            BackendPreference::Auto,
            &cache,
            SelectionConstraints {
                require_d3d12_streamline: false,
                vulkan_backend_ready: true,
            },
        )
        .unwrap();

        assert_eq!(decision.selected, BackendKind::Vulkan);
        assert!(decision.used_benchmark_cache);
    }

    #[test]
    fn auto_selector_respects_manual_override() {
        let prof = dual_profile();
        let decision = AutoBackendSelector::select(
            &prof,
            BackendPreference::D3D12,
            &BenchmarkCache::default(),
            SelectionConstraints {
                require_d3d12_streamline: false,
                vulkan_backend_ready: true,
            },
        )
        .unwrap();
        assert_eq!(decision.selected, BackendKind::D3D12);
    }

    #[test]
    fn engine_manages_renderer_lifecycle_present_resize_and_shutdown() {
        struct MockRenderer {
            w: u32,
            h: u32,
            frames: u64,
            waited: bool,
        }
        impl GfxRenderer for MockRenderer {
            fn backend_kind(&self) -> BackendKind { BackendKind::Vulkan }
            fn gpu_name(&self) -> &str { "Mock GPU" }
            fn dimensions(&self) -> (u32, u32) { (self.w, self.h) }
            fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError> {
                Ok(MemoryBudgetInfo { local_budget_bytes: 6 << 30, local_usage_bytes: 1 << 30, ..Default::default() })
            }
            fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError> {
                self.w = width;
                self.h = height;
                Ok(())
            }
            fn render_clear_frame(&mut self, _c: [f32; 4]) -> Result<FramePresentReport, HalError> {
                self.frames += 1;
                Ok(FramePresentReport {
                    frame_index: self.frames,
                    backend: BackendKind::Vulkan,
                    gpu_name: "Mock GPU".into(),
                    width: self.w,
                    height: self.h,
                    frame_time_ms: 4.0,
                })
            }
            fn wait_idle(&mut self) -> Result<(), HalError> {
                self.waited = true;
                Ok(())
            }
        }

        let mut eng = XumaEngine::bootstrap(
            BackendPreference::Auto,
            MemoryPolicyMode::Auto,
            &BenchmarkCache::default(),
            SelectionConstraints::default(),
        )
        .unwrap();
        eng.attach_renderer(Box::new(MockRenderer { w: 1280, h: 720, frames: 0, waited: false }));
        let r1 = eng.present_clear_frame([0.1, 0.2, 0.3, 1.0]).unwrap();
        assert_eq!((r1.width, r1.height), (1280, 720));
        eng.resize(1600, 900).unwrap();
        let r2 = eng.present_clear_frame([0.1, 0.2, 0.3, 1.0]).unwrap();
        assert_eq!((r2.width, r2.height), (1600, 900));
        eng.shutdown().unwrap();
    }
}
