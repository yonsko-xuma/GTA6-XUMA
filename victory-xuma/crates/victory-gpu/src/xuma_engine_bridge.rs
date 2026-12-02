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
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use victory_formats::texture::{Dimension, Layout};
use xuma_mem::{BudgetSnapshot, MIB, MemoryController, MemoryPolicyMode, PressureLevel};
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
    controller: MemoryController,
    recorder: FrameTimeRecorder,
    last_csv_export: Instant,
    csv_path: PathBuf,
    session_csv_path: PathBuf,
    session_started: Instant,
    session_header_written: bool,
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
    /// Rodada 1 detailed pipeline metrics (`card_clock`, `relay`, `cardmeter`, `two_queues`).
    relay_copy_on: bool,
    async_queue_plan: bool,
    card_idle_ms: f64,
    card_starve_ms: f64,
    cpu_wait_gpu_ms: f64,
    gpu_busy_pct: f64,
    relay_flights: f64,
    relay_fetch_ms: f64,
    relay_land_ms: f64,
    meter_lists_ms: f64,
    meter_sync_ms: f64,
    meter_check_ms: f64,
    copy_prep_ms: f64,
    copy_prep_mb: f64,
    tex_prep_ms: f64,
    tex_prep_mb: f64,
    readback_ms: f64,
    readback_mb: f64,
    ac_subs: f64,
    ac_placed: f64,
    ac_free: f64,
    ac_read_both: f64,
    ac_state_blocked: f64,
    ac_waits: f64,
}

static BRIDGE: OnceLock<Mutex<XumaBridgeState>> = OnceLock::new();
static CONSOLE_TAG: OnceLock<u8> = OnceLock::new();
static CACHE_ENABLED: OnceLock<bool> = OnceLock::new();
static GOVERNOR_ENABLED: OnceLock<bool> = OnceLock::new();

// Lock-free published snapshot of the latest `xuma_mem::GovernorDecision` for hot paths.
static GOV_READY: AtomicBool = AtomicBool::new(false);
static GOV_TEXTURE_ROOM: AtomicU64 = AtomicU64::new(0);
static GOV_EVICT_HIGH: AtomicU64 = AtomicU64::new(0);
static GOV_EVICT_LOW: AtomicU64 = AtomicU64::new(0);
static GOV_REBAR_CAP: AtomicU64 = AtomicU64::new(0);
static GOV_SOFT_LIMIT: AtomicU64 = AtomicU64::new(0);
static GOV_LOCAL_USAGE: AtomicU64 = AtomicU64::new(0);
static GOV_PRESSURE_LEVEL: AtomicU32 = AtomicU32::new(0);
static GOV_ALLOW_SPECULATIVE: AtomicBool = AtomicBool::new(true);
static GOV_SHARED_SPILL: AtomicBool = AtomicBool::new(false);

#[inline]
pub(crate) fn detile_cache_enabled() -> bool {
    *CACHE_ENABLED.get_or_init(|| {
        std::env::var("XUMA_DETILE_CACHE")
            .map(|v| v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true)
    })
}

#[inline]
pub(crate) fn unified_governor_enabled() -> bool {
    *GOVERNOR_ENABLED.get_or_init(|| {
        std::env::var("XUMA_UNIFIED_GOVERNOR")
            .map(|v| v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true)
    })
}

/// Phase F1 lock-free seam for `resource::room_line`: caps texture pool room under pressure/spill.
#[inline]
pub(crate) fn governor_texture_room_bytes(base_line: u64) -> u64 {
    if !unified_governor_enabled() || !GOV_READY.load(Ordering::Acquire) {
        return base_line;
    }
    let room = GOV_TEXTURE_ROOM.load(Ordering::Relaxed);
    if room > 0 { base_line.min(room) } else { base_line }
}

/// Phase F1 lock-free seam for `resource::slot_evict`: tightens eviction watermarks under Hard/SharedSpill.
#[inline]
pub(crate) fn governor_evict_pcts(budget: u64, high_pct: u64, low_pct: u64) -> (u64, u64) {
    if !unified_governor_enabled()
        || !GOV_READY.load(Ordering::Acquire)
        || budget == 0
        || GOV_PRESSURE_LEVEL.load(Ordering::Relaxed) < PressureLevel::Hard.as_u32()
    {
        return (high_pct, low_pct);
    }
    let gov_high = (GOV_EVICT_HIGH.load(Ordering::Relaxed).saturating_mul(100) / budget).clamp(50, 97);
    let gov_low = (GOV_EVICT_LOW.load(Ordering::Relaxed).saturating_mul(100) / budget)
        .clamp(40, gov_high.saturating_sub(1));
    (high_pct.min(gov_high), low_pct.min(gov_low))
}

/// Phase F1 lock-free seam for `shadow::window_mapped_for`: bounds ReBAR allocations within `rebar_cap_bytes`.
#[inline]
pub(crate) fn allow_rebar_window(current_rebar_bytes: u64, alloc_bytes: u64) -> bool {
    if !unified_governor_enabled() || !GOV_READY.load(Ordering::Acquire) {
        return true;
    }
    let shared_spill = GOV_SHARED_SPILL.load(Ordering::Relaxed);
    let pressure = GOV_PRESSURE_LEVEL.load(Ordering::Relaxed);
    let cap = GOV_REBAR_CAP.load(Ordering::Relaxed);
    let local_usage = GOV_LOCAL_USAGE.load(Ordering::Relaxed);
    let soft_limit = GOV_SOFT_LIMIT.load(Ordering::Relaxed);
    !shared_spill
        && pressure <= PressureLevel::Soft.as_u32()
        && cap > 0
        && current_rebar_bytes.saturating_add(alloc_bytes) <= cap
        && local_usage.saturating_add(alloc_bytes) <= soft_limit
}

/// Phase F1 lock-free seam for `pool::staging`: defers speculative staging growth above normal pressure.
#[inline]
pub(crate) fn allow_speculative_growth() -> bool {
    if !unified_governor_enabled() || !GOV_READY.load(Ordering::Acquire) {
        return true;
    }
    GOV_ALLOW_SPECULATIVE.load(Ordering::Relaxed)
}

/// Phase F1 lock-free seam for `pool::room`: surfaces Hard/SharedSpill pressure to slab reclamation.
#[inline]
pub(crate) fn is_under_pressure() -> bool {
    if !unified_governor_enabled() || !GOV_READY.load(Ordering::Acquire) {
        return false;
    }
    GOV_PRESSURE_LEVEL.load(Ordering::Relaxed) >= PressureLevel::Hard.as_u32()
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

fn resolve_l2_cache_bytes() -> u64 {
    if let Ok(raw) = std::env::var("XUMA_L2_CACHE_MB")
        && let Ok(mb) = raw.trim().parse::<u64>()
    {
        return mb.clamp(32, 2048) * MIB;
    }
    let total_ram = crate::residency::memory_status().map_or(16 << 30, |s| s.ullTotalPhys);
    if total_ram >= (24u64 << 30) {
        512 * MIB
    } else if total_ram >= (16u64 << 30) {
        256 * MIB
    } else {
        128 * MIB
    }
}

fn bridge() -> &'static Mutex<XumaBridgeState> {
    BRIDGE.get_or_init(|| {
        let home = resolve_xuma_home();
        let csv_path = home.join("xuma-scarlet-telemetry.csv");
        let session_csv_path = home.join("xuma-pipeline-session.csv");
        let mode_raw = std::env::var("VICTORY_XAMC").unwrap_or_default();
        let l2_bytes = resolve_l2_cache_bytes();
        tracing::info!(
            cache_enabled = detile_cache_enabled(),
            unified_governor = unified_governor_enabled(),
            l2_cache_mb = l2_bytes >> 20,
            csv_path = %csv_path.display(),
            session_csv_path = %session_csv_path.display(),
            "[XUMA-ENGINE] Runtime bridge v3 initialized (zero-sync-IO adaptive RAM LRU + unified governor + pipeline session CSV)"
        );
        Mutex::new(XumaBridgeState {
            ram_cache: RamTextureCache::new(l2_bytes),
            controller: MemoryController::new(
                MemoryPolicyMode::parse(&mode_raw),
                BudgetSnapshot::default(),
            ),
            recorder: FrameTimeRecorder::new(2048),
            last_csv_export: Instant::now(),
            csv_path,
            session_csv_path,
            session_started: Instant::now(),
            session_header_written: false,
            l2_hits: 0,
            misses: 0,
            bytes_saved_detile: 0,
            live_fps: 0.0,
            live_frame_ms: 0.0,
            live_cpu_ms: 0.0,
            live_gpu_ms: 0.0,
            live_draws: 0.0,
            live_dropped: 0.0,
            relay_copy_on: false,
            async_queue_plan: false,
            card_idle_ms: 0.0,
            card_starve_ms: 0.0,
            cpu_wait_gpu_ms: 0.0,
            gpu_busy_pct: 0.0,
            relay_flights: 0.0,
            relay_fetch_ms: 0.0,
            relay_land_ms: 0.0,
            meter_lists_ms: 0.0,
            meter_sync_ms: 0.0,
            meter_check_ms: 0.0,
            copy_prep_ms: 0.0,
            copy_prep_mb: 0.0,
            tex_prep_ms: 0.0,
            tex_prep_mb: 0.0,
            readback_ms: 0.0,
            readback_mb: 0.0,
            ac_subs: 0.0,
            ac_placed: 0.0,
            ac_free: 0.0,
            ac_read_both: 0.0,
            ac_state_blocked: 0.0,
            ac_waits: 0.0,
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

pub(crate) fn record_card_clock(idle_ms: f64, starve_ms: f64, cpu_wait_ms: f64, gpu_busy_pct: f64) {
    let Some(lock) = BRIDGE.get() else { return };
    let Ok(mut st) = lock.try_lock() else { return };
    st.card_idle_ms = idle_ms;
    st.card_starve_ms = starve_ms;
    st.cpu_wait_gpu_ms = cpu_wait_ms;
    st.gpu_busy_pct = gpu_busy_pct;
}

pub(crate) fn record_relay_timing(flights: f64, fetch_ms: f64, land_ms: f64) {
    let Some(lock) = BRIDGE.get() else { return };
    let Ok(mut st) = lock.try_lock() else { return };
    st.relay_flights = flights;
    st.relay_fetch_ms = fetch_ms;
    st.relay_land_ms = land_ms;
}

pub(crate) fn record_card_meter(lists_ms: f64, sync_ms: f64, check_ms: f64) {
    let Some(lock) = BRIDGE.get() else { return };
    let Ok(mut st) = lock.try_lock() else { return };
    st.meter_lists_ms = lists_ms;
    st.meter_sync_ms = sync_ms;
    st.meter_check_ms = check_ms;
}

pub(crate) fn record_two_queues_plan(
    compute_subs: f64,
    placed: f64,
    free: f64,
    read_both: f64,
    state_blocked: f64,
    waits: f64,
) {
    let Some(lock) = BRIDGE.get() else { return };
    let Ok(mut st) = lock.try_lock() else { return };
    st.ac_subs = compute_subs;
    st.ac_placed = placed;
    st.ac_free = free;
    st.ac_read_both = read_both;
    st.ac_state_blocked = state_blocked;
    st.ac_waits = waits;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_pipeline_prep(
    relay_copy_on: bool,
    async_queue_plan: bool,
    copy_ms: f64,
    copy_mb: f64,
    tex_ms: f64,
    tex_mb: f64,
    back_ms: f64,
    back_mb: f64,
) {
    let Some(lock) = BRIDGE.get() else { return };
    let Ok(mut st) = lock.try_lock() else { return };
    st.relay_copy_on = relay_copy_on;
    st.async_queue_plan = async_queue_plan;
    st.copy_prep_ms = copy_ms;
    st.copy_prep_mb = copy_mb;
    st.tex_prep_ms = tex_ms;
    st.tex_prep_mb = tex_mb;
    st.readback_ms = back_ms;
    st.readback_mb = back_mb;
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

    let mode = MemoryPolicyMode::parse(mode_str);
    let snap = BudgetSnapshot {
        local_budget_bytes: local_budget,
        local_usage_bytes: local_usage,
        shared_budget_bytes: shared_budget,
        shared_usage_bytes: shared_usage,
        process_ram_bytes: proc_ram_bytes,
        gpu_upload_supported,
        async_copy_supported: true,
    };
    if st.controller.mode() != mode {
        st.controller = MemoryController::new(mode, snap);
    } else {
        st.controller.update_budget(snap);
    }

    let limits = st.controller.limits();
    let dec = st.controller.decision();
    GOV_TEXTURE_ROOM.store(dec.texture_room_bytes, Ordering::Relaxed);
    GOV_EVICT_HIGH.store(dec.evict_high_bytes, Ordering::Relaxed);
    GOV_EVICT_LOW.store(dec.evict_low_bytes, Ordering::Relaxed);
    GOV_REBAR_CAP.store(dec.rebar_cap_bytes, Ordering::Relaxed);
    GOV_SOFT_LIMIT.store(limits.soft_limit_bytes, Ordering::Relaxed);
    GOV_LOCAL_USAGE.store(local_usage, Ordering::Relaxed);
    GOV_PRESSURE_LEVEL.store(dec.pressure.as_u32(), Ordering::Relaxed);
    GOV_ALLOW_SPECULATIVE.store(dec.allow_speculative_growth, Ordering::Relaxed);
    GOV_SHARED_SPILL.store(dec.shared_spill_active, Ordering::Relaxed);
    GOV_READY.store(
        local_budget > 0 && dec.texture_room_bytes > 0,
        Ordering::Release,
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
        let pool_free_mb = crate::pool::texture_room_try() >> 20;
        let pool_held_mb = crate::pool::texture_held_bytes() >> 20;
        tracing::info!(
            fps = format!("{:.1}", st.live_fps),
            cpu_ms = format!("{:.1}", st.live_cpu_ms),
            gpu_ms = format!("{:.1}", st.live_gpu_ms),
            dropped = format!("{:.0}", st.live_dropped),
            vram_mb = local_usage >> 20,
            soft_limit_mb = limits.soft_limit_bytes >> 20,
            gov_room_mb = dec.texture_room_bytes >> 20,
            rebar_cap_mb = dec.rebar_cap_bytes >> 20,
            shared_mb = shared_usage >> 20,
            pool_free_mb,
            pool_held_mb,
            pressure = dec.pressure.as_str(),
            shared_spill = dec.shared_spill_active,
            l2_hits = st.l2_hits,
            cache_hit_pct = format!("{hit_pct:.1}"),
            saved_mb = st.bytes_saved_detile >> 20,
            relay_copy = st.relay_copy_on,
            gpu_busy_pct = format!("{:.1}", st.gpu_busy_pct),
            gpu_idle_ms = format!("{:.2}", st.card_idle_ms),
            cpu_wait_ms = format!("{:.2}", st.cpu_wait_gpu_ms),
            relay_fetch_ms = format!("{:.2}", st.relay_fetch_ms),
            ac_placed = format!("{:.1}/{:.1}", st.ac_placed, st.ac_subs),
            "[XUMA-ENGINE] Live Scarlet telemetry"
        );

        let elapsed_s = st.session_started.elapsed().as_secs_f64();
        let header = "mode,samples,live_fps,live_frame_ms,live_cpu_ms,live_gpu_ms,live_draws,live_dropped,avg_fps,avg_ms,p95_ms,p99_ms,one_pct_low_fps,stutters,vram_used_mb,vram_budget_mb,soft_limit_mb,gov_room_mb,rebar_cap_mb,pressure,shared_spill,ram_mb,shared_mb,l2_hits,misses,cache_hit_pct,saved_detile_mb,elapsed_s,relay_copy,async_plan,gpu_busy_pct,gpu_idle_ms,gpu_starve_ms,cpu_wait_gpu_ms,relay_flights,relay_fetch_ms,relay_land_ms,meter_lists_ms,meter_sync_ms,meter_check_ms,copy_prep_ms,copy_prep_mb,tex_prep_ms,tex_prep_mb,readback_ms,readback_mb,ac_subs,ac_placed,ac_free,ac_read_both,ac_state_blocked,ac_waits,pool_free_mb,pool_held_mb\n";
        let row = format!(
            "{},{},{:.2},{:.2},{:.2},{:.2},{:.0},{:.0},{:.2},{:.3},{:.3},{:.3},{:.2},{},{},{},{},{},{},{},{},{},{},{},{},{:.1},{},{:.1},{},{},{:.1},{:.2},{:.2},{:.2},{:.1},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{},{}\n",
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
            dec.texture_room_bytes >> 20,
            dec.rebar_cap_bytes >> 20,
            dec.pressure.as_str(),
            u8::from(dec.shared_spill_active),
            proc_ram_bytes >> 20,
            shared_usage >> 20,
            st.l2_hits,
            st.misses,
            hit_pct,
            st.bytes_saved_detile >> 20,
            elapsed_s,
            u8::from(st.relay_copy_on),
            u8::from(st.async_queue_plan),
            st.gpu_busy_pct,
            st.card_idle_ms,
            st.card_starve_ms,
            st.cpu_wait_gpu_ms,
            st.relay_flights,
            st.relay_fetch_ms,
            st.relay_land_ms,
            st.meter_lists_ms,
            st.meter_sync_ms,
            st.meter_check_ms,
            st.copy_prep_ms,
            st.copy_prep_mb,
            st.tex_prep_ms,
            st.tex_prep_mb,
            st.readback_ms,
            st.readback_mb,
            st.ac_subs,
            st.ac_placed,
            st.ac_free,
            st.ac_read_both,
            st.ac_state_blocked,
            st.ac_waits,
            pool_free_mb,
            pool_held_mb,
        );
        if let Some(parent) = st.csv_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&st.csv_path, format!("{header}{row}"));
        if !st.session_header_written {
            if std::fs::write(&st.session_csv_path, format!("{header}{row}")).is_ok() {
                st.session_header_written = true;
            }
        } else if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&st.session_csv_path)
        {
            use std::io::Write as _;
            let _ = f.write_all(row.as_bytes());
        }
    }
}
