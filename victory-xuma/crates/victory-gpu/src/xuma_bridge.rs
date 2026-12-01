//! Dynamic C ABI v3 bridge to XUMA (`xuma.dll`) — Xbox Unified Memory Architecture for PC.
//!
//! Loaded dynamically via `LoadLibraryW` so `victory-gpu` consumes XUMA's live DXGI VRAM
//! telemetry, hardware profile classification, Schmitt-trigger commit admission, and
//! selective L1/L0 VRAM budgeting across a clean C ABI boundary with zero static coupling.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Device};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter3;
use windows::core::Interface;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[repr(C)]
struct XumaInitDesc {
    prefer_warp: u32,
    enable_debug_layer: u32,
    request_vram_reservation: u32,
    reservation_fraction: f64,
    adapter_filter_utf8: *const i8,
}

#[repr(C)]
struct XumaHardwareInfoC {
    adapter_name: [u8; 128],
    vendor_id: u32,
    device_id: u32,
    dedicated_vram_bytes: u64,
    shared_sys_bytes: u64,
    is_uma: u32,
    gpu_upload_heap_supported: u32,
    tiled_resources_tier: u32,
    raytracing_tier: u32,
    mesh_shader_tier: u32,
    hardware_profile: u32,
}

#[repr(C)]
struct XumaTelemetryC {
    frame_index: u64,
    vram_local_budget_bytes: u64,
    vram_local_usage_bytes: u64,
    vram_non_local_budget_bytes: u64,
    vram_non_local_usage_bytes: u64,
    sys_total_phys_bytes: u64,
    sys_avail_commit_bytes: u64,
    proc_private_commit_bytes: u64,
    vram_pressure: u32,
    commit_pressure: u32,
    overall_pressure: u32,
    budget_changed: u32,
}

#[repr(C)]
struct XumaPolicyC {
    hardware_profile: u32,
    vram_soft_limit_bytes: u64,
    vram_hard_limit_bytes: u64,
    ram_backing_limit_bytes: u64,
    staging_ring_bytes: u64,
    pcie_budget_per_frame_bytes: u64,
    eviction_grace_frames: u32,
    prefer_gpu_upload_rebar: u32,
    enable_tiled_64k_streaming: u32,
}

#[repr(C)]
struct XumaResidencyReportC {
    demoted_resources: u32,
    bytes_demoted_from_vram: u64,
    trimmed_empty_pools: u32,
    logical_total_bytes: u64,
    resident_vram_bytes: u64,
    cold_ram_backing_bytes: u64,
}

type AttachFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const XumaInitDesc, *mut *mut c_void) -> u32;
type DestroyFn = unsafe extern "C" fn(*mut c_void);
type GetHwFn = unsafe extern "C" fn(*const c_void, *mut XumaHardwareInfoC) -> u32;
type GetPolicyFn = unsafe extern "C" fn(*const c_void, *mut XumaPolicyC) -> u32;
type BeginFrameFn = unsafe extern "C" fn(*mut c_void, *mut XumaTelemetryC) -> u32;
type EndFrameFn = unsafe extern "C" fn(*mut c_void, u64, *mut XumaResidencyReportC) -> u32;
type AdmitFn = unsafe extern "C" fn(*const c_void) -> u32;
type NoteOomFn = unsafe extern "C" fn(*mut c_void);

struct XumaRuntime {
    ctx: *mut c_void,
    _destroy: DestroyFn,
    get_policy: GetPolicyFn,
    begin_frame: BeginFrameFn,
    end_frame: EndFrameFn,
    can_admit_upload: Option<AdmitFn>,
    can_grow_staging: Option<AdmitFn>,
    note_oom: Option<NoteOomFn>,
    last_sample: Instant,
}

// XumaContextHandle is internally synchronized; accessed strictly under RUNTIME mutex.
unsafe impl Send for XumaRuntime {}

static RUNTIME: Mutex<Option<XumaRuntime>> = Mutex::new(None);
static GPU_NAME: Mutex<String> = Mutex::new(String::new());
static ACTIVE: AtomicBool = AtomicBool::new(false);
static VRAM_USAGE_BYTES: AtomicU64 = AtomicU64::new(0);
static VRAM_BUDGET_BYTES: AtomicU64 = AtomicU64::new(0);
static SHARED_USAGE_BYTES: AtomicU64 = AtomicU64::new(0);
static PROC_COMMIT_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn proc_commit_bytes() -> u64 {
    PROC_COMMIT_BYTES.load(Ordering::Relaxed)
}
static VRAM_SOFT_BYTES: AtomicU64 = AtomicU64::new(0);
static VRAM_HARD_BYTES: AtomicU64 = AtomicU64::new(0);
static VRAM_PRESSURE: AtomicU32 = AtomicU32::new(0);
static COMMIT_PRESSURE: AtomicU32 = AtomicU32::new(0);
static HARDWARE_PROFILE: AtomicU32 = AtomicU32::new(1);
static CAN_ADMIT_UPLOAD: AtomicBool = AtomicBool::new(true);
static CAN_GROW_STAGING: AtomicBool = AtomicBool::new(true);

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn candidate_dll_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(env_p) = std::env::var("XUMA_DLL")
        && !env_p.trim().is_empty()
    {
        out.push(PathBuf::from(env_p));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        out.push(dir.join("xuma.dll"));
        out.push(dir.join("..\\..\\..\\xuma\\build\\xuma.dll"));
    }
    out.push(PathBuf::from(r"C:\Users\Gibelli\Desktop\GTOMG\xuma\build\xuma.dll"));
    out.push(PathBuf::from("xuma.dll"));
    out
}

unsafe fn load_xuma_dll() -> Option<*mut c_void> {
    for p in candidate_dll_paths() {
        let w = to_wide(&p.to_string_lossy());
        let h = unsafe { LoadLibraryW(w.as_ptr()) };
        if !h.is_null() {
            tracing::info!(path = %p.display(), "XUMA: loaded shared SDK");
            return Some(h);
        }
    }
    None
}

unsafe fn sym<T>(lib: *mut c_void, name: &[u8]) -> Option<T> {
    let p = unsafe { GetProcAddress(lib, name.as_ptr()) }?;
    Some(unsafe { std::mem::transmute_copy(&p) })
}

fn pressure_label(p: u32) -> &'static str {
    match p {
        0 => "Normal",
        1 => "Elevated",
        2 => "High",
        _ => "Critical",
    }
}

fn profile_label(p: u32) -> &'static str {
    match p {
        0 => "Discrete<=6GB",
        1 => "Discrete8GB",
        2 => "Discrete12GB",
        3 => "Discrete16GB+",
        4 => "IntegratedUMA",
        _ => "Unknown",
    }
}

/// Non-destructively attach XUMA (`xuma.dll`) to Victory's real D3D12 device, adapter, and queue.
pub(crate) fn attach(device: &ID3D12Device, adapter: Option<&IDXGIAdapter3>, queue: &ID3D12CommandQueue) {
    if ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let Some(lib) = (unsafe { load_xuma_dll() }) else {
        tracing::info!("XUMA: xuma.dll not found – running with stock Victory residency");
        return;
    };

    let (Some(attach_fn), Some(destroy_fn), Some(get_hw), Some(get_policy), Some(begin_frame), Some(end_frame)) = (
        unsafe { sym::<AttachFn>(lib, b"xuma_attach_d3d12\0") },
        unsafe { sym::<DestroyFn>(lib, b"xuma_destroy\0") },
        unsafe { sym::<GetHwFn>(lib, b"xuma_get_hardware_info\0") },
        unsafe { sym::<GetPolicyFn>(lib, b"xuma_get_policy\0") },
        unsafe { sym::<BeginFrameFn>(lib, b"xuma_begin_frame\0") },
        unsafe { sym::<EndFrameFn>(lib, b"xuma_end_frame\0") },
    ) else {
        tracing::warn!("XUMA: xuma.dll missing required C ABI v2/v3 exports");
        return;
    };

    let can_admit_upload = unsafe { sym::<AdmitFn>(lib, b"xuma_can_admit_upload\0") };
    let can_grow_staging = unsafe { sym::<AdmitFn>(lib, b"xuma_can_grow_staging\0") };
    let note_oom = unsafe { sym::<NoteOomFn>(lib, b"xuma_note_oom\0") };

    let desc = XumaInitDesc {
        prefer_warp: 0,
        enable_debug_layer: 0,
        request_vram_reservation: 0, // let Victory/Streamline manage DXGI reservation without conflict
        reservation_fraction: 0.70,
        adapter_filter_utf8: std::ptr::null(),
    };

    let mut ctx: *mut c_void = std::ptr::null_mut();
    let adapter_ptr = adapter.map_or(std::ptr::null_mut(), |a| a.as_raw());
    let rc = unsafe { attach_fn(device.as_raw(), adapter_ptr, queue.as_raw(), &desc, &mut ctx) };
    if rc != 0 || ctx.is_null() {
        tracing::warn!(status = rc, "XUMA: xuma_attach_d3d12 failed");
        return;
    }

    let mut hw: XumaHardwareInfoC = unsafe { std::mem::zeroed() };
    let _ = unsafe { get_hw(ctx, &mut hw) };
    let mut pol: XumaPolicyC = unsafe { std::mem::zeroed() };
    let _ = unsafe { get_policy(ctx, &mut pol) };
    let mut tele: XumaTelemetryC = unsafe { std::mem::zeroed() };
    let _ = unsafe { begin_frame(ctx, &mut tele) };

    VRAM_USAGE_BYTES.store(tele.vram_local_usage_bytes, Ordering::Relaxed);
    VRAM_BUDGET_BYTES.store(tele.vram_local_budget_bytes, Ordering::Relaxed);
    SHARED_USAGE_BYTES.store(tele.vram_non_local_usage_bytes, Ordering::Relaxed);
    PROC_COMMIT_BYTES.store(tele.proc_private_commit_bytes, Ordering::Relaxed);
    VRAM_SOFT_BYTES.store(pol.vram_soft_limit_bytes, Ordering::Relaxed);
    VRAM_HARD_BYTES.store(pol.vram_hard_limit_bytes, Ordering::Relaxed);
    VRAM_PRESSURE.store(tele.vram_pressure, Ordering::Relaxed);
    COMMIT_PRESSURE.store(tele.commit_pressure, Ordering::Relaxed);
    HARDWARE_PROFILE.store(hw.hardware_profile, Ordering::Relaxed);
    if let Some(f) = can_admit_upload {
        CAN_ADMIT_UPLOAD.store(unsafe { f(ctx) } != 0, Ordering::Relaxed);
    }
    if let Some(f) = can_grow_staging {
        CAN_GROW_STAGING.store(unsafe { f(ctx) } != 0, Ordering::Relaxed);
    }

    let name_end = hw.adapter_name.iter().position(|&b| b == 0).unwrap_or(hw.adapter_name.len());
    let gpu_name = String::from_utf8_lossy(&hw.adapter_name[..name_end]).into_owned();
    *GPU_NAME.lock().unwrap_or_else(|e| e.into_inner()) = gpu_name.clone();
    tracing::info!(
        gpu = %gpu_name,
        profile = profile_label(hw.hardware_profile),
        vram_budget_mb = tele.vram_local_budget_bytes >> 20,
        vram_soft_mb = pol.vram_soft_limit_bytes >> 20,
        vram_hard_mb = pol.vram_hard_limit_bytes >> 20,
        tiled_tier = hw.tiled_resources_tier,
        commit = pressure_label(tele.commit_pressure),
        "XUMA Stage 8 SDK attached to Victory"
    );

    *RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(XumaRuntime {
        ctx,
        _destroy: destroy_fn,
        get_policy,
        begin_frame,
        end_frame,
        can_admit_upload,
        can_grow_staging,
        note_oom,
        last_sample: Instant::now(),
    });
    ACTIVE.store(true, Ordering::Release);
}

/// Sample live XUMA DXGI VRAM + Windows Commit telemetry (rate-limited to ~4 Hz).
pub(crate) fn on_sweep_tick() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let Ok(mut guard) = RUNTIME.try_lock() else {
        return;
    };
    let Some(rt) = guard.as_mut() else {
        return;
    };
    if rt.last_sample.elapsed() < Duration::from_millis(250) {
        return;
    }
    rt.last_sample = Instant::now();

    let mut tele: XumaTelemetryC = unsafe { std::mem::zeroed() };
    if unsafe { (rt.begin_frame)(rt.ctx, &mut tele) } == 0 {
        VRAM_USAGE_BYTES.store(tele.vram_local_usage_bytes, Ordering::Relaxed);
        VRAM_BUDGET_BYTES.store(tele.vram_local_budget_bytes, Ordering::Relaxed);
        SHARED_USAGE_BYTES.store(tele.vram_non_local_usage_bytes, Ordering::Relaxed);
        PROC_COMMIT_BYTES.store(tele.proc_private_commit_bytes, Ordering::Relaxed);
        VRAM_PRESSURE.store(tele.vram_pressure, Ordering::Relaxed);
        COMMIT_PRESSURE.store(tele.commit_pressure, Ordering::Relaxed);

        if tele.budget_changed != 0 {
            let mut pol: XumaPolicyC = unsafe { std::mem::zeroed() };
            if unsafe { (rt.get_policy)(rt.ctx, &mut pol) } == 0 {
                VRAM_SOFT_BYTES.store(pol.vram_soft_limit_bytes, Ordering::Relaxed);
                VRAM_HARD_BYTES.store(pol.vram_hard_limit_bytes, Ordering::Relaxed);
            }
        }
        if let Some(f) = rt.can_admit_upload {
            CAN_ADMIT_UPLOAD.store(unsafe { f(rt.ctx) } != 0, Ordering::Relaxed);
        }
        if let Some(f) = rt.can_grow_staging {
            CAN_GROW_STAGING.store(unsafe { f(rt.ctx) } != 0, Ordering::Relaxed);
        }
        let mut rep: XumaResidencyReportC = unsafe { std::mem::zeroed() };
        let _ = unsafe { (rt.end_frame)(rt.ctx, 0, &mut rep) };
    }
}

#[inline]
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn vram_pressure() -> u32 {
    VRAM_PRESSURE.load(Ordering::Relaxed)
}

#[inline]
pub(crate) fn commit_pressure() -> u32 {
    COMMIT_PRESSURE.load(Ordering::Relaxed)
}

/// Schmitt-trigger upload admission from XUMA Stage 8 (never blocks critical one-shot bakes).
#[inline]
pub(crate) fn can_admit_upload(bake: bool) -> bool {
    if !is_active() || bake {
        return true;
    }
    CAN_ADMIT_UPLOAD.load(Ordering::Relaxed)
}

/// Schmitt-trigger staging growth admission from XUMA Stage 8.
#[inline]
pub(crate) fn can_grow_staging(bake: bool) -> bool {
    if !is_active() || bake {
        return true;
    }
    CAN_GROW_STAGING.load(Ordering::Relaxed)
}

/// Notify XUMA Stage 8 of an `E_OUTOFMEMORY` allocation failure (triggers 500 ms backoff).
pub(crate) fn note_oom() {
    if !is_active() {
        return;
    }
    CAN_ADMIT_UPLOAD.store(false, Ordering::Relaxed);
    CAN_GROW_STAGING.store(false, Ordering::Relaxed);
    if let Ok(mut guard) = RUNTIME.try_lock()
        && let Some(rt) = guard.as_mut()
        && let Some(f) = rt.note_oom
    {
        unsafe { f(rt.ctx) };
    }
}

/// On 8 GB discrete GPUs (e.g. RTX 4060 Ti, ~6.3-6.7 GB usable DXGI budget), allow up to
/// 1,152 MiB of hot shader/compute/skinning buffer copies on-card (with min size 512 KiB)
/// so heavy compute passes run in GDDR6 (288 GB/s) instead of PCIe (~14 GB/s) while still
/// keeping room for HELD_LEVELS textures + DLSS Frame Gen 2X.
pub(crate) fn recommended_card_buffer_cap_bytes() -> Option<u64> {
    if !is_active() {
        return None;
    }
    let profile = HARDWARE_PROFILE.load(Ordering::Relaxed);
    let budget = VRAM_BUDGET_BYTES.load(Ordering::Relaxed);
    if profile == 1 && budget >= (6u64 << 30) {
        return Some(1152u64 << 20);
    }
    if profile == 1 && budget >= (4u64 << 30) {
        return Some(768u64 << 20);
    }
    None
}

/// Gently tighten `resource::room_line` under XUMA `Critical` VRAM pressure without starving
/// high-resolution texture uploads below the base Frame Gen headroom.
#[inline]
pub(crate) fn adjusted_texture_room_line(budget: u64, base_line: u64) -> u64 {
    if !is_active() {
        return base_line;
    }
    match vram_pressure() {
        3 => base_line.min(budget / 100 * 88),
        _ => base_line,
    }
}

/// Compact live telemetry badge for Victory's window caption.
pub(crate) fn title_bar_tag() -> Option<String> {
    if !is_active() {
        return None;
    }
    let used_mb = VRAM_USAGE_BYTES.load(Ordering::Relaxed) >> 20;
    let budget_mb = VRAM_BUDGET_BYTES.load(Ordering::Relaxed) >> 20;
    let p = pressure_label(VRAM_PRESSURE.load(Ordering::Relaxed));
    Some(format!(" | XUMA {used_mb}/{budget_mb} MB [{p}]"))
}

/// Lightweight residency-class hint table fed by `XMemAlloc` (`victory-hle`):
/// tracks address ranges of transient/streaming GPU allocations (ring buffers,
/// command buffers, staging/dynamic buffers) so `shadow.rs` keeps them in fast
/// host/upload RAM instead of evicting hot textures/targets on 8 GB GPUs.
static TRANSIENT_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TRANSIENT_RANGES: std::sync::RwLock<Vec<(u64, u64)>> = std::sync::RwLock::new(Vec::new());

pub fn note_alloc_hint(addr: usize, len: usize, transient: bool) {
    if !transient || addr == 0 || len < (64 << 10) {
        return;
    }
    let start = addr as u64;
    let end = start.saturating_add(len as u64);
    let mut table = TRANSIENT_RANGES.write().unwrap_or_else(|e| e.into_inner());
    if table.len() >= 4096 {
        table.drain(0..512);
    }
    table.push((start, end));
    TRANSIENT_COUNT.store(table.len(), Ordering::Relaxed);
}

pub fn remove_alloc_hint(addr: usize) {
    if addr == 0 || TRANSIENT_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    let start = addr as u64;
    let mut table = TRANSIENT_RANGES.write().unwrap_or_else(|e| e.into_inner());
    let before = table.len();
    table.retain(|&(s, _)| s != start);
    if table.len() != before {
        TRANSIENT_COUNT.store(table.len(), Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn is_transient_range(start: u64, len: u64) -> bool {
    if TRANSIENT_COUNT.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let end = start.saturating_add(len);
    let table = TRANSIENT_RANGES.read().unwrap_or_else(|e| e.into_inner());
    table.iter().any(|&(a, b)| start >= a && end <= b)
}

/// Snapshot of live XUMA telemetry for the RDR2-style F1 settings overlay.
pub(crate) struct OverlaySnapshot {
    pub(crate) active: bool,
    pub(crate) gpu_name: String,
    #[allow(dead_code)]
    pub(crate) profile: &'static str,
    pub(crate) vram_used_mb: u64,
    pub(crate) vram_budget_mb: u64,
    pub(crate) vram_soft_mb: u64,
    pub(crate) shared_used_mb: u64,
    pub(crate) proc_commit_mb: u64,
    pub(crate) vram_pressure: u32,
    pub(crate) vram_pressure_name: &'static str,
    pub(crate) commit_pressure_name: &'static str,
    pub(crate) admit_upload: bool,
}

pub(crate) fn overlay_snapshot() -> OverlaySnapshot {
    let vp = vram_pressure();
    let cp = commit_pressure();
    OverlaySnapshot {
        active: is_active(),
        gpu_name: GPU_NAME.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        profile: profile_label(HARDWARE_PROFILE.load(Ordering::Relaxed)),
        vram_used_mb: VRAM_USAGE_BYTES.load(Ordering::Relaxed) >> 20,
        vram_budget_mb: VRAM_BUDGET_BYTES.load(Ordering::Relaxed) >> 20,
        vram_soft_mb: VRAM_SOFT_BYTES.load(Ordering::Relaxed) >> 20,
        shared_used_mb: SHARED_USAGE_BYTES.load(Ordering::Relaxed) >> 20,
        proc_commit_mb: PROC_COMMIT_BYTES.load(Ordering::Relaxed) >> 20,
        vram_pressure: vp,
        vram_pressure_name: pressure_label(vp),
        commit_pressure_name: pressure_label(cp),
        admit_upload: CAN_ADMIT_UPLOAD.load(Ordering::Relaxed),
    }
}
