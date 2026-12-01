//! XUMA Engine Runtime Bridge (`xuma_engine_bridge.rs`).
//!
//! One-way integration of the standalone `xuma-engine` crates directly into the
//! live Scarlet GPU pipeline:
//! - `xuma-stream`: Fast lock-bounded L2 RAM LRU cache (128 MiB) with ONCE-per-texture
//!   full `blake3` payload hashing (zero synchronous SSD I/O on the submitting thread).
//!   Toggleable via `XUMA_DETILE_CACHE=0` for instant A/B testing.
//! - `xuma-mem`: Dynamic `BudgetGovernor` (`compute_budget_limits`) with OS safety margin.
//! - `xuma-telemetry`: Live `FrameTimeRecorder` + real Scarlet FPS / CPU / GPU Busy /
//!   Dropped draws exported automatically to `%LOCALAPPDATA%\XUMA\xuma-scarlet-telemetry.csv`.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use victory_formats::texture::{Dimension, Layout};
use xuma_mem::{BudgetSnapshot, MIB, MemoryPolicyMode, compute_budget_limits};
use xuma_stream::{RamTextureCache, TextureKey};
use xuma_telemetry::FrameTimeRecorder;

/// Minimum subresource size (64 KiB) to cache — smaller mips detile faster inline than
/// hashing + locking.
pub(crate) const MIN_CACHE_BYTES: usize = 64 * 1024;
/// Maximum single subresource size (32 MiB) to avoid evicting the entire L2 RAM LRU.
pub(crate) const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Explicit result of a detiled-subresource cache lookup.
/// Only `Hit` allows the caller to skip `Layout::detile`.
pub(crate) enum CacheLookup {
    Hit,
    Miss(TextureKey),
    Skip,
}

struct XumaBridgeState {
    ram_cache: RamTextureCache,
    recorder: FrameTimeRecorder,
    last_csv_export: Instant,
    csv_path: PathBuf,
    l2_hits: u64,
    misses: u64,
    bytes_saved_detile: u64,
    /// Real screen metrics pushed from `host.rs`'s periodic frame-rate block.
    live_fps: f64,
    live_frame_ms: f64,
    live_cpu_ms: f64,
    live_gpu_ms: f64,
    live_draws: f64,
    live_dropped: f64,
}

static BRIDGE: OnceLock<Mutex<XumaBridgeState>> = OnceLock::new();
static CONSOLE_TAG: OnceLock<u8> = OnceLock::new();
static CACHE_ENABLED: OnceLock<bool> = OnceLock::new();

#[inline]
pub(crate) fn detile_cache_enabled() -> bool {
    *CACHE_ENABLED.get_or_init(|| {
        std::env::var("XUMA_DETILE_CACHE")
            .map(|v| v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true)
    })
}

fn console_tag() -> u8 {
    *CONSOLE_TAG.get_or_init(|| {
        let val = std::env::var("VICTORY_MENU_CONSOLE").unwrap_or_default();
        if val.eq_ignore_ascii_case("series-x") { 2 } else { 1 }
    })
}

fn resolve_xuma_home() -> PathBuf {
    if let Ok(p) = std::env::var("XUMA_HOME") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("XUMA");
        }
    }
    std::env::temp_dir().join("XUMA")
}

fn bridge() -> &'static Mutex<XumaBridgeState> {
    BRIDGE.get_or_init(|| {
        let home = resolve_xuma_home();
        let csv_path = home.join("xuma-scarlet-telemetry.csv");
        tracing::info!(
            cache_enabled = detile_cache_enabled(),
            csv_path = %csv_path.display(),
            "[XUMA-ENGINE] Runtime bridge v3 initialized (zero-sync-IO L2=128MB RAM LRU + once-per-texture blake3 + live FPS telemetry)"
        );
        Mutex::new(XumaBridgeState {
            ram_cache: RamTextureCache::new(128 * MIB),
            recorder: FrameTimeRecorder::new(2048),
            last_csv_export: Instant::now(),
            csv_path,
            l2_hits: 0,
            misses: 0,
            bytes_saved_detile: 0,
            live_fps: 0.0,
            live_frame_ms: 0.0,
            live_cpu_ms: 0.0,
            live_gpu_ms: 0.0,
            live_draws: 0.0,
            live_dropped: 0.0,
        })
    })
}

/// Computes the cryptographic base hash ONCE per texture over the ENTIRE tiled payload
/// and EVERY layout/swizzle/console parameter that influences `Layout::detile`.
pub(crate) fn hash_tiled_payload(layout: &Layout, tiled: &[u8]) -> [u8; 32] {
    let d = &layout.desc;
    let dim_tag: u8 = match d.dimension {
        Dimension::Tex1d => 1,
        Dimension::Tex2d => 2,
        Dimension::Tex3d => 3,
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"XUMA-DETILE-V3");
    hasher.update(&[console_tag(), dim_tag, layout.thick as u8]);
    hasher.update(&d.swizzle.0.to_le_bytes());
    hasher.update(&d.width.to_le_bytes());
    hasher.update(&d.height.to_le_bytes());
    hasher.update(&d.depth.to_le_bytes());
    hasher.update(&d.mips.to_le_bytes());
    hasher.update(&d.element_bytes.to_le_bytes());
    hasher.update(&d.block.to_le_bytes());
    hasher.update(&d.samples.to_le_bytes());
    hasher.update(&layout.slices.to_le_bytes());
    hasher.update(&layout.slice_size.to_le_bytes());
    hasher.update(&layout.size.to_le_bytes());
    hasher.update(&layout.first_tail_mip.to_le_bytes());
    hasher.update(&(tiled.len() as u64).to_le_bytes());
    hasher.update(tiled);
    *hasher.finalize().as_bytes()
}

/// Derives an O(1) subresource key (~50 ns) from the pre-hashed texture base digest.
#[allow(clippy::too_many_arguments)]
fn derive_subresource_key(
    base_hash: &[u8; 32],
    mip: u32,
    slice: u32,
    width: u32,
    height: u32,
    depth: u32,
    format: u32,
    pitch: usize,
    rows: u32,
    out_len: usize,
) -> TextureKey {
    let mut hasher = blake3::Hasher::new();
    hasher.update(base_hash);
    hasher.update(&mip.to_le_bytes());
    hasher.update(&slice.to_le_bytes());
    hasher.update(&width.to_le_bytes());
    hasher.update(&height.to_le_bytes());
    hasher.update(&depth.to_le_bytes());
    hasher.update(&format.to_le_bytes());
    hasher.update(&(pitch as u64).to_le_bytes());
    hasher.update(&rows.to_le_bytes());
    hasher.update(&(out_len as u64).to_le_bytes());
    TextureKey(*hasher.finalize().as_bytes())
}

/// Fast, zero-disk-I/O L2 RAM LRU lookup for a detiled texture subresource.
/// Returns `CacheLookup::Hit` ONLY when `linear` has been filled with an exact verified match.
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_fetch_detiled_fast(
    base_hash: &[u8; 32],
    mip: u32,
    slice: u32,
    width: u32,
    height: u32,
    depth: u32,
    format: u32,
    pitch: usize,
    rows: u32,
    linear: &mut [u8],
) -> CacheLookup {
    if linear.len() < MIN_CACHE_BYTES || linear.len() > MAX_CACHE_BYTES {
        return CacheLookup::Skip;
    }
    let key = derive_subresource_key(
        base_hash,
        mip,
        slice,
        width,
        height,
        depth,
        format,
        pitch,
        rows,
        linear.len(),
    );
    let Ok(mut st) = bridge().lock() else {
        return CacheLookup::Skip;
    };
    if let Some(hit) = st.ram_cache.get(key) {
        if hit.len() == linear.len() {
            linear.copy_from_slice(hit);
            st.l2_hits += 1;
            st.bytes_saved_detile = st.bytes_saved_detile.saturating_add(linear.len() as u64);
            return CacheLookup::Hit;
        }
    }
    st.misses += 1;
    CacheLookup::Miss(key)
}

/// Stores a newly detiled subresource into the L2 RAM LRU (no blocking disk I/O).
pub(crate) fn store_detiled(key: TextureKey, linear: &[u8]) {
    if linear.len() < MIN_CACHE_BYTES || linear.len() > MAX_CACHE_BYTES {
        return;
    }
    let Ok(mut st) = bridge().lock() else {
        return;
    };
    st.ram_cache.insert(key, linear.to_vec());
}

/// Records real Scarlet screen FPS, frame time, CPU/GPU busy ms, draws, and dropped draws.
pub(crate) fn record_live_frame_stats(
    fps: f64,
    frame_ms: f64,
    cpu_ms: f64,
    gpu_ms: f64,
    draws: f64,
    dropped: f64,
) {
    let Ok(mut st) = bridge().lock() else {
        return;
    };
    st.live_fps = fps;
    st.live_frame_ms = frame_ms;
    st.live_cpu_ms = cpu_ms;
    st.live_gpu_ms = gpu_ms;
    st.live_draws = draws;
    st.live_dropped = dropped;
    if frame_ms > 0.1 && frame_ms < 2000.0 {
        st.recorder.push_ms(frame_ms);
    }
}

/// Live snapshot for the in-game `XUMA SETTINGS` overlay: `(cache_hit_pct, saved_detile_mb, l2_hits)`.
pub(crate) fn cache_hud_summary() -> (f64, u64, u64) {
    let Some(lock) = BRIDGE.get() else {
        return (0.0, 0, 0);
    };
    let Ok(st) = lock.lock() else {
        return (0.0, 0, 0);
    };
    let total = st.l2_hits + st.misses;
    let pct = if total > 0 { (st.l2_hits as f64) * 100.0 / (total as f64) } else { 0.0 };
    (pct, st.bytes_saved_detile >> 20, st.l2_hits)
}

/// Called periodically from `host.rs` to compute `xuma-mem` budget limits and export
/// live real-FPS + VRAM/Shared/Cache telemetry to `xuma-scarlet-telemetry.csv`.
pub(crate) fn on_frame_tick(
    mode_str: &str,
    local_budget: u64,
    local_usage: u64,
    shared_budget: u64,
    shared_usage: u64,
    proc_ram_bytes: u64,
    gpu_upload_supported: bool,
) {
    let Ok(mut st) = bridge().lock() else {
        return;
    };

    let limits = compute_budget_limits(
        MemoryPolicyMode::parse(mode_str),
        &BudgetSnapshot {
            local_budget_bytes: local_budget,
            local_usage_bytes: local_usage,
            shared_budget_bytes: shared_budget,
            shared_usage_bytes: shared_usage,
            process_ram_bytes: proc_ram_bytes,
            gpu_upload_supported,
            async_copy_supported: true,
        },
    );

    if st.last_csv_export.elapsed().as_secs() >= 5 {
        st.last_csv_export = Instant::now();
        let stats = st.recorder.compute_stats();
        let total = st.l2_hits + st.misses;
        let hit_pct = if total > 0 {
            (st.l2_hits as f64) * 100.0 / (total as f64)
        } else {
            0.0
        };
        tracing::info!(
            fps = format!("{:.1}", st.live_fps),
            cpu_ms = format!("{:.1}", st.live_cpu_ms),
            gpu_ms = format!("{:.1}", st.live_gpu_ms),
            dropped = format!("{:.0}", st.live_dropped),
            vram_mb = local_usage >> 20,
            soft_limit_mb = limits.soft_limit_bytes >> 20,
            shared_mb = shared_usage >> 20,
            l2_hits = st.l2_hits,
            cache_hit_pct = format!("{hit_pct:.1}"),
            saved_mb = st.bytes_saved_detile >> 20,
            "[XUMA-ENGINE] Live Scarlet telemetry"
        );

        let csv = format!(
            "mode,samples,live_fps,live_frame_ms,live_cpu_ms,live_gpu_ms,live_draws,live_dropped,avg_fps,avg_ms,p95_ms,p99_ms,one_pct_low_fps,stutters,vram_used_mb,vram_budget_mb,soft_limit_mb,ram_mb,shared_mb,l2_hits,misses,cache_hit_pct,saved_detile_mb\n\
             {},{},{:.2},{:.2},{:.2},{:.2},{:.0},{:.0},{:.2},{:.3},{:.3},{:.3},{:.2},{},{},{},{},{},{},{},{},{:.1},{}\n",
            limits.effective_mode.as_str(),
            stats.sample_count,
            st.live_fps,
            st.live_frame_ms,
            st.live_cpu_ms,
            st.live_gpu_ms,
            st.live_draws,
            st.live_dropped,
            stats.avg_fps,
            stats.avg_ms,
            stats.p95_ms,
            stats.p99_ms,
            stats.one_percent_low_fps,
            stats.stutter_count,
            local_usage >> 20,
            local_budget >> 20,
            limits.soft_limit_bytes >> 20,
            proc_ram_bytes >> 20,
            shared_usage >> 20,
            st.l2_hits,
            st.misses,
            hit_pct,
            st.bytes_saved_detile >> 20,
        );
        if let Some(parent) = st.csv_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&st.csv_path, csv);
    }
}
