//! XUMA Telemetry & Benchmark Metrics (`xuma-telemetry`).
//!
//! Collects frame-time distributions (avg, p95, p99, 1% lows, stutter counts),
//! memory/transfer counters, and formats structured `[XUMA-UMA]` log lines and CSV reports.

use serde::{Deserialize, Serialize};
use xuma_hal::BackendKind;

/// Rolling frame-time statistics computed from real measured frame durations.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameTimeStats {
    pub sample_count: usize,
    pub avg_ms: f64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub one_percent_low_fps: f64,
    pub avg_fps: f64,
    pub stutter_count: usize,
}

/// Fixed-capacity ring buffer for frame-time measurements (no hot-path allocations).
pub struct FrameTimeRecorder {
    samples_ms: Vec<f64>,
    capacity: usize,
    cursor: usize,
    filled: bool,
}

impl FrameTimeRecorder {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16);
        Self {
            samples_ms: vec![0.0; cap],
            capacity: cap,
            cursor: 0,
            filled: false,
        }
    }

    pub fn push_ms(&mut self, ms: f64) {
        if !ms.is_finite() || ms <= 0.0 {
            return;
        }
        self.samples_ms[self.cursor] = ms;
        self.cursor = (self.cursor + 1) % self.capacity;
        if self.cursor == 0 {
            self.filled = true;
        }
    }

    pub fn compute_stats(&self) -> FrameTimeStats {
        let count = if self.filled { self.capacity } else { self.cursor };
        if count == 0 {
            return FrameTimeStats::default();
        }
        let mut sorted: Vec<f64> = self.samples_ms[..count].to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));

        let sum: f64 = sorted.iter().sum();
        let avg_ms = sum / (count as f64);
        let median_ms = sorted[count / 2];
        let p95_ms = sorted[((count as f64 * 0.95) as usize).min(count - 1)];
        let p99_ms = sorted[((count as f64 * 0.99) as usize).min(count - 1)];

        // 1% low = average of the slowest 1% frames.
        let worst_n = ((count as f64 * 0.01).ceil() as usize).max(1);
        let worst_slice = &sorted[count - worst_n..];
        let worst_avg_ms = worst_slice.iter().sum::<f64>() / (worst_n as f64);

        let stutter_threshold = (median_ms * 2.0).max(33.33);
        let stutter_count = sorted.iter().filter(|&&v| v > stutter_threshold).count();

        FrameTimeStats {
            sample_count: count,
            avg_ms,
            median_ms,
            p95_ms,
            p99_ms,
            one_percent_low_fps: if worst_avg_ms > 0.0 {
                1000.0 / worst_avg_ms
            } else {
                0.0
            },
            avg_fps: if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 },
            stutter_count,
        }
    }
}

/// Snapshot emitted with the `[XUMA-UMA]` log prefix.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UmaTelemetrySnapshot {
    pub backend: String,
    pub mode: String,
    pub vram_used_mb: u64,
    pub vram_budget_mb: u64,
    pub shared_used_mb: u64,
    pub proc_ram_mb: u64,
    pub hot_count: usize,
    pub hot_mb: u64,
    pub dynamic_count: usize,
    pub dynamic_mb: u64,
    pub cold_count: usize,
    pub cold_mb: u64,
    pub xfer_mb_per_frame: f64,
    pub xfer_ops: u64,
    pub avoided_mb_per_frame: f64,
    pub gpu_upload_mb_per_frame: f64,
    pub copy_queue_mb_per_frame: f64,
    pub xfer_ms: f64,
    pub fence_wait_ms: f64,
    pub cache_hit_rate_pct: f64,
    pub evictions: u64,
    pub alloc_failures: u64,
    pub controller_us: u64,
}

impl UmaTelemetrySnapshot {
    pub fn format_log_line(&self) -> String {
        format!(
            "[XUMA-UMA] backend={} mode={} vram={}/{}MB shared={}MB proc_ram={}MB tiers(HOT={}/{}MB DYN={}/{}MB COLD={}/{}MB) xfer={:.2}MB/f({}ops) avoided={:.2}MB/f gpu_up={:.2}MB/f copyq={:.2}MB/f xfer_ms={:.2} fence_ms={:.2} cache_hit={:.1}% evicted={} alloc_fail={} ctrl_us={}",
            self.backend,
            self.mode,
            self.vram_used_mb,
            self.vram_budget_mb,
            self.shared_used_mb,
            self.proc_ram_mb,
            self.hot_count,
            self.hot_mb,
            self.dynamic_count,
            self.dynamic_mb,
            self.cold_count,
            self.cold_mb,
            self.xfer_mb_per_frame,
            self.xfer_ops,
            self.avoided_mb_per_frame,
            self.gpu_upload_mb_per_frame,
            self.copy_queue_mb_per_frame,
            self.xfer_ms,
            self.fence_wait_ms,
            self.cache_hit_rate_pct,
            self.evictions,
            self.alloc_failures,
            self.controller_us,
        )
    }
}

/// Stored benchmark entry for comparative backend evaluation (Phase 5 & Phase 7).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackendBenchmarkEntry {
    pub backend: BackendKind,
    pub gpu_name: String,
    pub driver_version: String,
    pub engine_version: String,
    pub cpu_submit_ms: f64,
    pub gpu_exec_ms: f64,
    pub upload_ms: f64,
    pub detile_ms: f64,
    pub peak_vram_mb: u64,
    pub peak_ram_mb: u64,
    pub frame_stats: FrameTimeStats,
}

impl BackendBenchmarkEntry {
    pub fn to_csv_header() -> &'static str {
        "backend,gpu,driver,engine,avg_ms,p95_ms,p99_ms,one_pct_low_fps,stutters,cpu_submit_ms,gpu_exec_ms,upload_ms,detile_ms,peak_vram_mb,peak_ram_mb"
    }

    pub fn to_csv_row(&self) -> String {
        format!(
            "{},{},{},{},{:.3},{:.3},{:.3},{:.2},{},{:.3},{:.3},{:.3},{:.3},{},{}",
            self.backend.as_str(),
            self.gpu_name.replace(',', " "),
            self.driver_version,
            self.engine_version,
            self.frame_stats.avg_ms,
            self.frame_stats.p95_ms,
            self.frame_stats.p99_ms,
            self.frame_stats.one_percent_low_fps,
            self.frame_stats.stutter_count,
            self.cpu_submit_ms,
            self.gpu_exec_ms,
            self.upload_ms,
            self.detile_ms,
            self.peak_vram_mb,
            self.peak_ram_mb,
        )
    }
}

/// Ray Tracing & Raster comparative benchmark record (Section 7 of XUMA Engine Architecture).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RayTracingBenchmarkEntry {
    pub backend: BackendKind,
    pub mode_label: String,
    pub gpu_ms: f64,
    pub cpu_ms: f64,
    pub bvh_build_ms: f64,
    pub bvh_update_ms: f64,
    pub rt_dispatch_ms: f64,
    pub denoiser_ms: f64,
    pub vram_used_mb: u64,
    pub ram_used_mb: u64,
    pub ray_count: u64,
    pub frame_stats: FrameTimeStats,
}

impl RayTracingBenchmarkEntry {
    pub fn to_csv_header() -> &'static str {
        "backend,mode,gpu_ms,cpu_ms,bvh_build_ms,bvh_update_ms,rt_dispatch_ms,denoiser_ms,vram_mb,ram_mb,ray_count,avg_ms,p95_ms,p99_ms,stutters"
    }

    pub fn to_csv_row(&self) -> String {
        format!(
            "{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{},{},{},{:.3},{:.3},{:.3},{}",
            self.backend.as_str(),
            self.mode_label,
            self.gpu_ms,
            self.cpu_ms,
            self.bvh_build_ms,
            self.bvh_update_ms,
            self.rt_dispatch_ms,
            self.denoiser_ms,
            self.vram_used_mb,
            self.ram_used_mb,
            self.ray_count,
            self.frame_stats.avg_ms,
            self.frame_stats.p95_ms,
            self.frame_stats.p99_ms,
            self.frame_stats.stutter_count,
        )
    }
}

/// Phase F5 unified 11-metric CPU/GPU/Memory/Transfer pipeline snapshot for A/B validation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PipelineMetricsSnapshot {
    pub backend: String,
    pub mode: String,
    pub cpu_util_pct: f64,
    pub gpu_util_pct: f64,
    pub gpu_busy_ms: f64,
    pub gpu_idle_ms: f64,
    pub cpu_wait_ms: f64,
    pub gpu_queue_starvation_ms: f64,
    pub copy_engine_util_pct: f64,
    pub vram_used_mb: u64,
    pub vram_budget_mb: u64,
    pub ram_staging_mb: u64,
    pub frame_avg_ms: f64,
    pub frame_p95_ms: f64,
    pub frame_p99_ms: f64,
    pub one_pct_low_fps: f64,
    pub transfer_avg_ms: f64,
    pub in_flight_frames: u32,
    pub l3_cache_hit_pct: f64,
}

impl PipelineMetricsSnapshot {
    pub fn to_csv_header() -> &'static str {
        "backend,mode,cpu_util_pct,gpu_util_pct,gpu_busy_ms,gpu_idle_ms,cpu_wait_ms,gpu_queue_starvation_ms,copy_engine_util_pct,vram_used_mb,vram_budget_mb,ram_staging_mb,frame_avg_ms,frame_p95_ms,frame_p99_ms,one_pct_low_fps,transfer_avg_ms,in_flight_frames,l3_cache_hit_pct"
    }

    pub fn to_csv_row(&self) -> String {
        format!(
            "{},{},{:.1},{:.1},{:.3},{:.3},{:.3},{:.3},{:.1},{},{},{},{:.3},{:.3},{:.3},{:.2},{:.3},{},{:.1}",
            self.backend,
            self.mode,
            self.cpu_util_pct,
            self.gpu_util_pct,
            self.gpu_busy_ms,
            self.gpu_idle_ms,
            self.cpu_wait_ms,
            self.gpu_queue_starvation_ms,
            self.copy_engine_util_pct,
            self.vram_used_mb,
            self.vram_budget_mb,
            self.ram_staging_mb,
            self.frame_avg_ms,
            self.frame_p95_ms,
            self.frame_p99_ms,
            self.one_pct_low_fps,
            self.transfer_avg_ms,
            self.in_flight_frames,
            self.l3_cache_hit_pct,
        )
    }

    pub fn format_summary_line(&self) -> String {
        format!(
            "[XUMA-PIPE] backend={} mode={} ring={} cpu={:.1}% gpu={:.1}% (busy={:.3}ms idle={:.3}ms starve={:.3}ms) cpu_wait={:.3}ms copy_eng={:.1}% vram={}/{}MB ram_stage={}MB frame={:.3}ms (p95={:.3} p99={:.3} 1%low={:.1}) xfer={:.3}ms l3_hit={:.1}%",
            self.backend,
            self.mode,
            self.in_flight_frames,
            self.cpu_util_pct,
            self.gpu_util_pct,
            self.gpu_busy_ms,
            self.gpu_idle_ms,
            self.gpu_queue_starvation_ms,
            self.cpu_wait_ms,
            self.copy_engine_util_pct,
            self.vram_used_mb,
            self.vram_budget_mb,
            self.ram_staging_mb,
            self.frame_avg_ms,
            self.frame_p95_ms,
            self.frame_p99_ms,
            self.one_pct_low_fps,
            self.transfer_avg_ms,
            self.l3_cache_hit_pct,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_time_recorder_computes_percentiles_and_stutters() {
        let mut rec = FrameTimeRecorder::new(100);
        for _ in 0..98 {
            rec.push_ms(16.0);
        }
        rec.push_ms(40.0); // stutter (> 33.33ms & > 2x median)
        rec.push_ms(50.0); // stutter

        let stats = rec.compute_stats();
        assert_eq!(stats.sample_count, 100);
        assert_eq!(stats.stutter_count, 2);
        assert!(stats.p99_ms >= 40.0);
        assert!(stats.one_percent_low_fps < 30.0);
        assert!(stats.avg_fps > 55.0);
    }

    #[test]
    fn uma_log_line_has_required_prefix() {
        let snap = UmaTelemetrySnapshot {
            backend: "D3D12".into(),
            mode: "BALANCED".into(),
            vram_used_mb: 6100,
            vram_budget_mb: 6800,
            ..Default::default()
        };
        let line = snap.format_log_line();
        assert!(line.starts_with("[XUMA-UMA] "));
        assert!(line.contains("vram=6100/6800MB"));
    }

    #[test]
    fn pipeline_metrics_snapshot_formats_csv_and_summary() {
        let p = PipelineMetricsSnapshot {
            backend: "Vulkan".into(),
            mode: "Async3Queue-Ring3".into(),
            cpu_util_pct: 42.5,
            gpu_util_pct: 94.0,
            gpu_busy_ms: 0.410,
            gpu_idle_ms: 0.025,
            cpu_wait_ms: 0.012,
            gpu_queue_starvation_ms: 0.008,
            copy_engine_util_pct: 18.2,
            vram_used_mb: 5800,
            vram_budget_mb: 7181,
            ram_staging_mb: 12,
            frame_avg_ms: 0.435,
            frame_p95_ms: 0.520,
            frame_p99_ms: 0.610,
            one_pct_low_fps: 1639.3,
            transfer_avg_ms: 0.048,
            in_flight_frames: 3,
            l3_cache_hit_pct: 100.0,
        };
        assert_eq!(PipelineMetricsSnapshot::to_csv_header().split(',').count(), 19);
        let row = p.to_csv_row();
        assert_eq!(row.split(',').count(), 19);
        let line = p.format_summary_line();
        assert!(line.starts_with("[XUMA-PIPE] "));
        assert!(line.contains("ring=3"));
        assert!(line.contains("l3_hit=100.0%"));
    }
}
