//! `VICTORY_SAMPLED_MARKS=1` (off by default): which view heap slots
//! shaders read textures through. Translated shaders set a slot's bit in a
//! device-local VRAM buffer (`victory_shader::emit::SLOT_SAMPLED`) when they
//! read or sample a texture picked from the heap (once per wave for uniform
//! indices via `WaveIsFirstLane`). Every [`SWEEP_EVERY`] frames, `present`
//! copies the bitmask to a cached `READBACK` buffer and clears the VRAM buffer
//! from a zero `UPLOAD` buffer on the GPU, avoiding PCIe/BAR contention on
//! GPUs without full-VRAM Resizable BAR. Slot eviction cannot tell otherwise
//! whether a texture picked by index is used (`crate::resource::slot_evict`).
//! The marks alone only count how many such textures it could let go; with
//! `VICTORY_SAMPLED_EVICT=1` it lets them go ([`evict_on`]).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use victory_shader::emit::SAMPLED_MARKS;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RANGE, D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_STATE_COMMON,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATES, D3D12_RESOURCE_TRANSITION_BARRIER,
    ID3D12GraphicsCommandList, ID3D12Resource,
};

struct Marks {
    /// Device-local (`D3D12_HEAP_TYPE_DEFAULT`) UAV bitmask written by shaders.
    buffer: ID3D12Resource,
    /// Cached system-RAM `READBACK` buffer populated every [`SWEEP_EVERY`] frames.
    readback: ID3D12Resource,
    /// Permanent CPU mapping of `readback` ([`SAMPLED_MARKS`] dwords).
    readback_ptr: *const u32,
    /// Zero-filled `UPLOAD` buffer used to clear `buffer` on the GPU.
    zero: ID3D12Resource,
    gpu: u64,
    /// By slot: the frame (low 32 bits, at least 1) it was last marked in.
    seen: Box<[AtomicU32]>,
    /// Submission number (returned by `Host::execute_own`, tracked by `FINISHED`)
    /// of the in-flight GPU->readback copy (`0` when idle).
    pending_fence: AtomicU64,
    /// Frame number when the in-flight readback was recorded.
    pending_frame: AtomicU64,
    /// Last frame on which a readback copy was scheduled.
    last_copy_frame: AtomicU64,
}

// SAFETY: the buffers and mapping live as long as the process; `readback_ptr`
// is only read after `pending_fence` completes on the GPU.
unsafe impl Send for Marks {}
// SAFETY: as above.
unsafe impl Sync for Marks {}

static MARKS: std::sync::OnceLock<Option<Marks>> = std::sync::OnceLock::new();

/// Readback cadence in frames (~0.5–1.5 s, well inside slot eviction's idle
/// window of ~300 frames).
const SWEEP_EVERY: u64 = 30;

/// Last time the 5-second telemetry summary was logged (ms).
static LAST_LOG_MS: AtomicU64 = AtomicU64::new(0);

/// Of slot eviction's last pass: textures it may not take as a slot
/// shaders pick by index shows them, of them those no shader marked within
/// the idle time, and their bytes.
pub(crate) static COLD: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn marks() -> Option<&'static Marks> {
    MARKS
        .get_or_init(|| {
            if !victory_shader::emit::sampled_marks_on() {
                return None;
            }
            let host = crate::host::host()?;
            let bytes = u64::from(SAMPLED_MARKS) * 4;
            let buffer = host.uav_buffer(bytes)?;
            let readback = host.read_back_buffer(bytes)?;
            let (zero, zero_ptr) = host.upload_buffer(bytes)?;
            crate::host::name(&buffer, || "texture slots shaders sampled (VRAM)".into());
            crate::host::name(&readback, || "texture slots shaders sampled (readback)".into());
            crate::host::name(&zero, || "texture slots shaders sampled (zero clear)".into());
            let mut readback_raw: *mut std::ffi::c_void = std::ptr::null_mut();
            let range = D3D12_RANGE { Begin: 0, End: bytes as usize };
            // SAFETY: fresh readback buffer of `bytes`, upload buffer of `bytes`.
            let gpu = unsafe {
                std::ptr::write_bytes(zero_ptr, 0, bytes as usize);
                if let Err(e) = readback.Map(0, Some(&range), Some(&mut readback_raw)) {
                    tracing::warn!(error = %e, "could not map sampled marks readback buffer");
                    return None;
                }
                buffer.GetGPUVirtualAddress()
            };
            tracing::info!(
                sweep_every = SWEEP_EVERY,
                "texture slots shaders sample are marked in VRAM DEFAULT heap (VICTORY_SAMPLED_MARKS=1)"
            );
            Some(Marks {
                buffer,
                readback,
                readback_ptr: readback_raw.cast(),
                zero,
                gpu,
                seen: (0..SAMPLED_MARKS as usize * 32).map(|_| AtomicU32::new(0)).collect(),
                pending_fence: AtomicU64::new(0),
                pending_frame: AtomicU64::new(0),
                last_copy_frame: AtomicU64::new(0),
            })
        })
        .as_ref()
}

/// The marks' GPU address, for a draw whose shaders mark (`u<SLOT_SAMPLED>`).
pub(crate) fn gpu() -> Option<u64> {
    Some(marks()?.gpu)
}

/// Alignment granularity for [`used_words_for`].
const PARTS: usize = 8;

/// The dwords [`consume_readback`] scans: those of the slots a view heap has.
fn used_words() -> usize {
    used_words_for(victory_shader::emit::view_heap_limit())
}

/// [`used_words`] for a heap whose null slot is `null` (0: no limit).
fn used_words_for(null: u32) -> usize {
    let slots = match null {
        0 => SAMPLED_MARKS as usize * 32,
        null => null as usize + 1,
    };
    slots.div_ceil(32).next_multiple_of(4 * PARTS).min(SAMPLED_MARKS as usize)
}

/// Live-switchable sampled-slot eviction mode (`VICTORY_SAMPLED_EVICT`):
/// - `0` (`"0"` / `"off"`): disabled
/// - `1` (`""` / `"auto"`): enabled automatically on `<= 12 GiB` VRAM cards
///   (with 25 s idle window + `>= 64 KiB` size guard to avoid foliage flicker)
/// - `2` (`"1"` / `"on"`): enabled on all GPUs
static EVICT_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(u8::MAX);

fn parse_evict_mode(raw: Option<&str>) -> u8 {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false") => 0,
        Some("1" | "on" | "true" | "all") => 2,
        _ => 1,
    }
}

pub(crate) fn set_live_evict(value: &str) {
    let mode = parse_evict_mode(Some(value));
    EVICT_MODE.store(mode, Relaxed);
    tracing::info!(mode, raw = value, "VICTORY_SAMPLED_EVICT updated live");
}

fn evict_mode() -> u8 {
    let cur = EVICT_MODE.load(Relaxed);
    if cur != u8::MAX {
        return cur;
    }
    let parsed = parse_evict_mode(std::env::var("VICTORY_SAMPLED_EVICT").ok().as_deref());
    EVICT_MODE.store(parsed, Relaxed);
    parsed
}

/// With `VICTORY_SAMPLED_EVICT=auto|1` (and the marks): slot eviction lets go
/// of large (`>= 256 KiB`) textures picked by index that no shader marked within
/// the long safety window (`crate::descriptor::evictable_slots`), and a slot of
/// theirs a shader reads again is queued as a title write (see [`evicted`]).
pub(crate) fn evict_on() -> bool {
    if !victory_shader::emit::sampled_marks_on() {
        return false;
    }
    match evict_mode() {
        0 => false,
        2 => true,
        _ => {
            // AUTO: enable on <= 12 GiB VRAM GPUs (e.g. 8 GB RTX 4060 Ti / 4060 / 3070
            // and 12 GB RTX 4070 / 3060) where 1.5-2.0 GB of unsampled bindless textures
            // otherwise cause PCIe thrash and <2-minute VRAM exhaustion in Series X.
            crate::host::host()
                .and_then(|h| h.video_memory())
                .is_some_and(|[budget, ..]| budget <= (12u64 << 30))
        }
    }
}

/// Minimum texture size (bytes) eligible for sampled bindless eviction
/// (`VICTORY_SAMPLED_MIN_KB`, default `64` KiB). Under Smart Mip Ceiling (1024px)
/// most world BC1/BC7 textures average ~67 KiB, so 64 KiB reclaims ~1.4 GB of
/// dead bindless VRAM on 8 GB cards while keeping tiny `< 64 KiB` LUTs, UI icons,
/// and alpha/noise micro-textures permanently immune (paired with 25s idle window).
pub(crate) fn evict_min_bytes() -> u64 {
    static MIN_BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MIN_BYTES.get_or_init(|| {
        std::env::var("VICTORY_SAMPLED_MIN_KB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(64)
            .clamp(0, 16_384)
            << 10
    })
}

/// Minimum idle window (ms) before an unsampled bindless texture may be evicted
/// (`VICTORY_SAMPLED_IDLE_MS`, default `25_000` ms, `15_000` ms when over budget).
/// Far longer than the old 3 s cutoff so panning the camera never evicts visible foliage.
pub(crate) fn evict_idle_ms(over_budget: bool) -> u64 {
    static BASE_MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let base = *BASE_MS.get_or_init(|| {
        std::env::var("VICTORY_SAMPLED_IDLE_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(25_000)
            .clamp(8_000, 110_000)
    });
    if over_budget { base.min(15_000) } else { base }
}

/// Slots picked by index that slot eviction put back to null, by index,
/// with the heaps (addresses) they are of.
static EVICTED: std::sync::Mutex<std::collections::BTreeMap<u32, Vec<usize>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());
static EVICTED_ANY: AtomicBool = AtomicBool::new(false);

/// Slots woken during [`consume_readback`], drained by [`wake_pending`] after
/// `Host::present_planes` releases `self.presenter`'s lock.
static PENDING_AGAIN: std::sync::Mutex<Vec<(usize, u32)>> = std::sync::Mutex::new(Vec::new());
static PENDING_AGAIN_ANY: AtomicBool = AtomicBool::new(false);

/// Slots of [`EVICTED`] noted, and queued again when a shader read them.
pub(crate) static AGAIN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Slot `index` of heap `heap`, picked by index, was put back to null by
/// slot eviction: the next mark of it queues it again.
pub(crate) fn evicted(heap: usize, index: u32) {
    let mut e = EVICTED.lock().unwrap_or_else(|e| e.into_inner());
    let heaps = e.entry(index).or_default();
    if !heaps.contains(&heap) {
        heaps.push(heap);
        EVICTED_ANY.store(true, Relaxed);
        AGAIN[0].fetch_add(1, Relaxed);
    }
}

/// Re-queues slots woken by the last readback, called after `Host::presenter`
/// lock is released so `crate::descriptor::sampled_again` never nests under it.
pub(crate) fn wake_pending() {
    if !PENDING_AGAIN_ANY.swap(false, Relaxed) {
        return;
    }
    let pending = std::mem::take(&mut *PENDING_AGAIN.lock().unwrap_or_else(|e| e.into_inner()));
    for (heap, index) in pending {
        crate::descriptor::sampled_again(heap, index);
        AGAIN[1].fetch_add(1, Relaxed);
    }
}

fn barrier(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// Called inside `Host::present_planes` while the present command list is open.
/// Consumes any completed readback and, every [`SWEEP_EVERY`] frames, records a
/// GPU copy of the VRAM bitmask into `readback` followed by a GPU clear.
/// Returns `true` if a copy was recorded (caller must invoke [`sent`] after
/// executing the command list).
pub(crate) fn on_present(host: &crate::host::Host, list: &ID3D12GraphicsCommandList, frame: u64) -> bool {
    let Some(m) = MARKS.get().and_then(|o| o.as_ref()) else {
        return false;
    };
    let pending = m.pending_fence.load(Relaxed);
    if pending != 0 {
        if !host.submission_finished(pending) {
            return false;
        }
        m.pending_fence.store(0, Relaxed);
        let copy_frame = m.pending_frame.load(Relaxed);
        consume_readback(m, copy_frame);
    }
    let last = m.last_copy_frame.load(Relaxed);
    if frame < last.saturating_add(SWEEP_EVERY) {
        return false;
    }
    m.last_copy_frame.store(frame, Relaxed);
    // SAFETY: `list` is open on the direct queue; `buffer` starts in COMMON
    // (implicitly promotes to COPY_SOURCE on CopyResource) and returns to
    // COMMON so the next frame's shaders promote it to UNORDERED_ACCESS.
    unsafe {
        list.CopyResource(&m.readback, &m.buffer);
        let to_dest = barrier(&m.buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        list.ResourceBarrier(&[to_dest]);
        list.CopyResource(&m.buffer, &m.zero);
        let to_common = barrier(&m.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        list.ResourceBarrier(&[to_common]);
    }
    true
}

/// Called right after `present_planes` submits the command list in which
/// [`on_present`] returned `true`. `fence` is the submission number returned by
/// `Host::execute_own` (0 if synchronous, in which case the readback is
/// consumed immediately).
pub(crate) fn sent(fence: u64, frame: u64) {
    let Some(m) = MARKS.get().and_then(|o| o.as_ref()) else {
        return;
    };
    if fence == 0 {
        consume_readback(m, frame);
    } else {
        m.pending_frame.store(frame, Relaxed);
        m.pending_fence.store(fence, Relaxed);
    }
}

/// Scans the cached system-RAM readback buffer, records `frame` for every
/// marked slot, and queues any evicted slots into [`PENDING_AGAIN`].
fn consume_readback(m: &Marks, frame: u64) {
    let stamp = (frame as u32).max(1);
    let mut marked = 0u64;
    let watched = EVICTED_ANY.load(Relaxed);
    let mut again = Vec::new();
    // SAFETY: `readback_ptr` points to `SAMPLED_MARKS` dwords in cached RAM,
    // and the GPU copy fence has already completed.
    let words = unsafe { std::slice::from_raw_parts(m.readback_ptr, used_words()) };
    for (w, &word) in words.iter().enumerate() {
        if word == 0 {
            continue;
        }
        let mut bits = word;
        marked += u64::from(bits.count_ones());
        while bits != 0 {
            let slot = w * 32 + bits.trailing_zeros() as usize;
            m.seen[slot].store(stamp, Relaxed);
            if watched {
                again.push(slot as u32);
            }
            bits &= bits - 1;
        }
    }
    if !again.is_empty() {
        let back: Vec<(u32, Vec<usize>)> = {
            let mut e = EVICTED.lock().unwrap_or_else(|e| e.into_inner());
            let found = again.iter().filter_map(|&i| Some((i, e.remove(&i)?))).collect();
            if e.is_empty() {
                EVICTED_ANY.store(false, Relaxed);
            }
            found
        };
        if !back.is_empty() {
            let mut pending = PENDING_AGAIN.lock().unwrap_or_else(|e| e.into_inner());
            for (index, heaps) in back {
                for heap in heaps {
                    pending.push((heap, index));
                }
            }
            PENDING_AGAIN_ANY.store(true, Relaxed);
        }
    }
    let now = crate::host::now_ms();
    if now >= LAST_LOG_MS.load(Relaxed) + 5000 {
        LAST_LOG_MS.store(now, Relaxed);
        let [blocked, cold, bytes] = COLD.each_ref().map(|c| c.load(Relaxed));
        let [noted, queued] = AGAIN.each_ref().map(|c| c.load(Relaxed));
        let waiting = EVICTED.lock().unwrap_or_else(|e| e.into_inner()).len();
        tracing::info!(
            "texture slots shaders sampled (VICTORY_SAMPLED_MARKS=1, VRAM): {marked} marked over the last {SWEEP_EVERY} frames; \
             slot eviction's last pass: of {blocked} textures shown by a slot shaders pick by index, \
             {cold} were marked by no shader within its idle time ({} MB){}",
            bytes >> 20,
            if evict_on() {
                format!(
                    "; let go with them (VICTORY_SAMPLED_EVICT=1), since the start: {noted} slots picked by index put back to null, \
                     {queued} of them queued again as a shader read them, {waiting} null now"
                )
            } else {
                String::new()
            }
        );
    }
}

/// Whether a shader marked slot `index` in frame `cutoff` or later; `None`
/// without marks.
pub(crate) fn sampled_since(index: u32, cutoff: u64) -> Option<bool> {
    let m = MARKS.get()?.as_ref()?;
    Some(seen_since(m.seen.get(index as usize)?.load(Relaxed), cutoff))
}

/// Whether `VICTORY_SAMPLED_MARKS=1` has read its marks back at least once and a shader marked slot `index` within the last `frames`
/// frames; `None` when sampled marks are off or still warming up.
pub(crate) fn sampled_lately(index: u32, frames: u64) -> Option<bool> {
    let m = MARKS.get()?.as_ref()?;
    // (The last readback's frame; 0: none yet, still warming up.)
    let last = m.last_copy_frame.load(Relaxed);
    if last == 0 {
        return None;
    }
    let cutoff = last.saturating_sub(frames);
    Some(seen_since(m.seen.get(index as usize)?.load(Relaxed), cutoff))
}

/// Whether a `seen` stamp is of frame `cutoff` or later (both by their low
/// 32 bits; 0: never marked).
fn seen_since(stamp: u32, cutoff: u64) -> bool {
    stamp != 0 && stamp.wrapping_sub(cutoff as u32) < 1 << 31
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_used_words_cover_the_heap_in_whole_parts() {
        use super::{PARTS, SAMPLED_MARKS, used_words_for};
        for null in [0, 999_999, (1 << 21) - 1, (1 << 22) - 1, 31] {
            let w = used_words_for(null);
            assert!(w.is_multiple_of(4 * PARTS) && w <= SAMPLED_MARKS as usize, "{null}");
            assert!(null == 0 || w * 32 > null as usize, "{null}");
        }
        assert_eq!(used_words_for(0), SAMPLED_MARKS as usize);
    }

    #[test]
    fn a_stamp_counts_from_the_cutoff_on() {
        use super::seen_since;
        assert!(!seen_since(0, 0));
        assert!(seen_since(10, 10));
        assert!(seen_since(11, 10));
        assert!(!seen_since(9, 10));
        // Across the wrap of the low 32 bits.
        assert!(seen_since(3, u64::from(u32::MAX) - 2));
        assert!(!seen_since(u32::MAX - 3, (1u64 << 32) + 2));
    }
}
