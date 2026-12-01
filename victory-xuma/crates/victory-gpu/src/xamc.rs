//! XUMA Adaptive Memory Controller (XAMC).
//!
//! Modular logical hybrid-memory controller for PC DirectX 12 (`RAM` + `VRAM`
//! + `D3D12_HEAP_TYPE_GPU_UPLOAD` / Resizable BAR + async `COPY` queue).
//!
//! Design invariants:
//! - Preserves the conventional `v2.11.0` path byte-for-byte in [`XamcMode::Compatibility`]
//!   and whenever `GPUUploadHeapSupported == false`.
//! - Never treats the full physical VRAM (e.g., 8 GiB) as XUMA's budget: always
//!   queries DXGI's dynamic local budget and reserves an OS/DWM safety margin.
//! - Multi-factor resource classification (`HOT` / `DYNAMIC` / `COLD`) — never
//!   classifies by size alone.
//! - Never uses `GPU_UPLOAD` indiscriminately for textures, render targets, or
//!   GPU-written buffers (write-combined CPU reads over PCIe are avoided).
//! - Fence-gated lifecycle: never evicts or reuses a resource while
//!   `in_flight_fence > completed_fence`.
//! - All telemetry logs use the `[XUMA-UMA]` prefix.

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// Operating mode of the XUMA Adaptive Memory Controller (`VICTORY_XAMC`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum XamcMode {
    /// Automatic selection based on dynamic DXGI local VRAM budget & commit pressure.
    Auto = 0,
    /// Prioritizes HOT resources in local VRAM and aggressive GPU_UPLOAD / Copy Queue routing.
    Performance = 1,
    /// Balanced VRAM/RAM policy — protects 8 GiB GPUs from WDDM PCIe paging thrash.
    Balanced = 2,
    /// Conventional `v2.11.0` fallback behavior (XAMC routing disabled).
    Compatibility = 3,
}

impl XamcMode {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "perf" | "performance" | "1" => Self::Performance,
            "bal" | "balanced" | "2" => Self::Balanced,
            "compat" | "compatibility" | "off" | "0" => Self::Compatibility,
            _ => Self::Auto,
        }
    }

    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Performance,
            2 => Self::Balanced,
            3 => Self::Compatibility,
            _ => Self::Auto,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Performance => "PERFORMANCE",
            Self::Balanced => "BALANCED",
            Self::Compatibility => "COMPATIBILITY",
        }
    }
}

/// Live mode (`255` = uninitialized, read once from `VICTORY_XAMC`).
static LIVE_MODE: AtomicU8 = AtomicU8::new(255);

pub(crate) fn mode() -> XamcMode {
    let cur = LIVE_MODE.load(Ordering::Relaxed);
    if cur != 255 {
        return XamcMode::from_u8(cur);
    }
    let parsed = std::env::var("VICTORY_XAMC")
        .map(|v| XamcMode::parse(&v))
        .unwrap_or(XamcMode::Auto);
    let _ = LIVE_MODE.compare_exchange(255, parsed as u8, Ordering::Relaxed, Ordering::Relaxed);
    XamcMode::from_u8(LIVE_MODE.load(Ordering::Relaxed))
}

/// Live F1 update for `VICTORY_XAMC`.
pub(crate) fn set_live_mode(raw: &str) {
    let next = XamcMode::parse(raw);
    LIVE_MODE.store(next as u8, Ordering::Relaxed);
    tracing::info!(mode = next.as_str(), "[XUMA-UMA] live mode updated (VICTORY_XAMC)");
}

/// Logical resource category for classification & transfer routing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResourceKind {
    RenderTarget,
    DepthStencil,
    SampledTexture,
    ConstantBuffer,
    VertexIndexBuffer,
    StructuredBuffer,
    Window,
}

impl ResourceKind {
    /// Whether this resource kind is structurally allowed on a write-combined
    /// `D3D12_HEAP_TYPE_GPU_UPLOAD` buffer (never textures, RTs, or depth buffers).
    pub(crate) fn gpu_upload_eligible(self) -> bool {
        matches!(
            self,
            Self::ConstantBuffer | Self::VertexIndexBuffer | Self::StructuredBuffer | Self::Window
        )
    }

    /// Whether this resource kind is pinned/non-evictable during active frames.
    pub(crate) fn non_evictable(self) -> bool {
        matches!(self, Self::RenderTarget | Self::DepthStencil)
    }
}

/// Three-tier logical residency classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tier {
    /// Frequently accessed; top priority for local VRAM residency.
    Hot,
    /// Frequently CPU-updated write-only buffers; candidates for GPU_UPLOAD / Copy Queue.
    Dynamic,
    /// Infrequently accessed; stays in system RAM or evicted safely once GPU fence completes.
    Cold,
}

/// Current placement of a tracked resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    LocalVram,
    GpuUploadBar,
    SystemRam,
}

/// Routing verdict produced by the Transfer Manager for a buffer upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferRoute {
    /// Direct CPU write into `D3D12_HEAP_TYPE_GPU_UPLOAD` (ReBAR) — zero staging copy.
    GpuUploadHeap,
    /// Asynchronous `D3D12_COMMAND_LIST_TYPE_COPY` queue (`upq.rs`) ordered by copy fence.
    AsyncCopyQueue,
    /// Conventional `v2.11.0` staging + `DIRECT` queue `CopyBufferRegion` fallback.
    ConventionalDirect,
}

/// Dynamic DXGI + OS memory snapshot consumed by [`BudgetGovernor`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BudgetSnapshot {
    pub(crate) dxgi_local_budget_bytes: u64,
    pub(crate) dxgi_local_usage_bytes: u64,
    pub(crate) dxgi_shared_budget_bytes: u64,
    pub(crate) dxgi_shared_usage_bytes: u64,
    pub(crate) process_ram_bytes: u64,
    pub(crate) gpu_upload_supported: bool,
}

/// Computed dynamic VRAM limits with OS safety margin and Schmitt-trigger thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BudgetLimits {
    pub(crate) effective_mode: XamcMode,
    /// Margin explicitly reserved for Windows / DWM / other processes.
    pub(crate) os_margin_bytes: u64,
    /// Effective DXGI budget available to XUMA (`dxgi_local_budget - os_margin`).
    pub(crate) effective_budget_bytes: u64,
    /// Soft ceiling: below this, `GPU_UPLOAD` and speculative promotions are admitted.
    pub(crate) soft_limit_bytes: u64,
    /// Hard ceiling: above this, cold eviction runs and `GPU_UPLOAD` falls back.
    pub(crate) hard_limit_bytes: u64,
    /// Hysteresis release line: pressure clears only when usage falls below this.
    pub(crate) release_limit_bytes: u64,
    /// Max VRAM allowed for `D3D12_HEAP_TYPE_GPU_UPLOAD` buffers under current mode.
    pub(crate) gpu_upload_cap_bytes: u64,
    /// Minimum transfer size (bytes) that justifies routing to the async `COPY` queue.
    pub(crate) copy_queue_min_bytes: u64,
}

/// Computes dynamic VRAM limits from live DXGI telemetry (never hardcodes 8 GiB).
pub(crate) fn compute_budget_limits(requested: XamcMode, snap: &BudgetSnapshot) -> BudgetLimits {
    let budget = snap.dxgi_local_budget_bytes;
    let effective_mode = match requested {
        XamcMode::Auto => {
            // <= 9 GiB DXGI budget (e.g. 8 GiB VRAM GPU with ~6.7 GiB DXGI budget) -> Balanced;
            // >= 10 GiB DXGI budget (12-24 GiB VRAM GPUs) -> Performance.
            if budget == 0 || budget <= 9 * GIB {
                XamcMode::Balanced
            } else {
                XamcMode::Performance
            }
        }
        other => other,
    };

    if effective_mode == XamcMode::Compatibility || budget == 0 {
        return BudgetLimits {
            effective_mode,
            os_margin_bytes: 0,
            effective_budget_bytes: budget,
            soft_limit_bytes: budget,
            hard_limit_bytes: budget,
            release_limit_bytes: budget,
            gpu_upload_cap_bytes: 0,
            copy_queue_min_bytes: u64::MAX,
        };
    }

    // Reserve at least 512 MiB or 10% of the DXGI local budget for OS/DWM/other apps.
    let os_margin_bytes = (budget / 10).max(512 * MIB).min(budget / 3);
    let effective_budget_bytes = budget.saturating_sub(os_margin_bytes);

    let (soft_pct, hard_pct, release_pct, bar_pct, copyq_min) = match effective_mode {
        XamcMode::Performance => (86u64, 93u64, 78u64, 14u64, 2 * MIB),
        XamcMode::Balanced | XamcMode::Auto => (80u64, 88u64, 72u64, 10u64, 4 * MIB),
        XamcMode::Compatibility => (100, 100, 100, 0, u64::MAX),
    };

    let soft_limit_bytes = effective_budget_bytes * soft_pct / 100;
    let hard_limit_bytes = effective_budget_bytes * hard_pct / 100;
    let release_limit_bytes = effective_budget_bytes * release_pct / 100;
    let gpu_upload_cap_bytes = if snap.gpu_upload_supported {
        (effective_budget_bytes * bar_pct / 100).clamp(128 * MIB, 1024 * MIB)
    } else {
        0
    };

    BudgetLimits {
        effective_mode,
        os_margin_bytes,
        effective_budget_bytes,
        soft_limit_bytes,
        hard_limit_bytes,
        release_limit_bytes,
        gpu_upload_cap_bytes,
        copy_queue_min_bytes: copyq_min,
    }
}

/// Coalesced dirty-range tracker for a single resource.
/// Prevents redundant full-resource copies when only sub-ranges changed.
#[derive(Clone, Debug, Default)]
pub(crate) struct DirtyRangeTracker {
    ranges: Vec<(u64, u64)>,
}

impl DirtyRangeTracker {
    /// Marks `[offset, offset + len)` dirty and merges overlapping or nearby
    /// ranges within `coalesce_gap` bytes.
    pub(crate) fn mark(&mut self, offset: u64, len: u64, coalesce_gap: u64) {
        if len == 0 {
            return;
        }
        let end = offset.saturating_add(len);
        self.ranges.push((offset, end));
        self.coalesce(coalesce_gap);
    }

    fn coalesce(&mut self, gap: u64) {
        if self.ranges.len() <= 1 {
            return;
        }
        self.ranges.sort_unstable_by_key(|r| r.0);
        let mut out: Vec<(u64, u64)> = Vec::with_capacity(self.ranges.len());
        for (start, end) in self.ranges.drain(..) {
            if let Some(last) = out.last_mut()
                && start <= last.1.saturating_add(gap)
            {
                last.1 = last.1.max(end);
                continue;
            }
            out.push((start, end));
        }
        self.ranges = out;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub(crate) fn dirty_bytes(&self) -> u64 {
        self.ranges.iter().map(|(a, b)| b.saturating_sub(*a)).sum()
    }

    /// Takes all coalesced dirty ranges and returns `(ranges, bytes_avoided)`
    /// relative to a full-resource copy of `resource_size`.
    pub(crate) fn take(&mut self, resource_size: u64) -> (Vec<(u64, u64)>, u64) {
        let taken = std::mem::take(&mut self.ranges);
        let dirty: u64 = taken.iter().map(|(a, b)| b.saturating_sub(*a)).sum();
        let avoided = if taken.is_empty() {
            resource_size
        } else {
            resource_size.saturating_sub(dirty)
        };
        (taken, avoided)
    }
}

/// Per-resource metadata tracked by [`AdaptiveController`].
#[derive(Clone, Debug)]
pub(crate) struct ResourceRecord {
    pub(crate) id: u64,
    pub(crate) kind: ResourceKind,
    pub(crate) size_bytes: u64,
    pub(crate) placement: Placement,
    pub(crate) tier: Tier,
    /// Exponential moving average of accesses per frame (fixed-point x100).
    pub(crate) access_ema_x100: u32,
    /// Exponential moving average of CPU writes per frame (fixed-point x100).
    pub(crate) dirty_ema_x100: u32,
    /// Last frame this resource was bound or accessed.
    pub(crate) last_access_frame: u64,
    /// Last frame this resource was modified by the CPU.
    pub(crate) last_dirty_frame: u64,
    /// True if GPU shaders write to this resource (blocks write-combined GPU_UPLOAD).
    pub(crate) gpu_written: bool,
    /// Highest GPU fence value still referencing this resource (`0` = idle).
    pub(crate) in_flight_fence: u64,
    /// Reusable allocation hit counter.
    pub(crate) reuse_count: u32,
    /// Dirty sub-ranges pending upload.
    pub(crate) dirty: DirtyRangeTracker,
}

impl ResourceRecord {
    pub(crate) fn new(id: u64, kind: ResourceKind, size_bytes: u64, placement: Placement, gpu_written: bool, frame: u64) -> Self {
        let initial_tier = if kind.non_evictable() {
            Tier::Hot
        } else {
            Tier::Cold
        };
        Self {
            id,
            kind,
            size_bytes,
            placement,
            tier: initial_tier,
            access_ema_x100: 100,
            dirty_ema_x100: 0,
            last_access_frame: frame,
            last_dirty_frame: 0,
            gpu_written,
            in_flight_fence: 0,
            reuse_count: 0,
            dirty: DirtyRangeTracker::default(),
        }
    }

    /// Computes multi-factor residency score (higher = stronger claim on local VRAM).
    /// Considers frequency, recency, transfer cost, size efficiency, dirty ratio, and kind.
    pub(crate) fn priority_score(&self, current_frame: u64) -> u64 {
        if self.kind.non_evictable() {
            return u64::MAX / 2;
        }
        let age = current_frame.saturating_sub(self.last_access_frame);
        let recency_weight: u64 = match age {
            0..=2 => 1000,
            3..=15 => 600,
            16..=60 => 250,
            61..=240 => 80,
            _ => 10,
        };
        let freq_weight = u64::from(self.access_ema_x100).min(2000);
        // Transfer cost bonus: larger textures/buffers cost more PCIe time to re-upload,
        // bounded so size alone can never dominate frequency + recency.
        let xfer_cost_bonus = (self.size_bytes / (256 * 1024)).min(300);
        let kind_bonus: u64 = match self.kind {
            ResourceKind::RenderTarget | ResourceKind::DepthStencil => 2000,
            ResourceKind::ConstantBuffer | ResourceKind::VertexIndexBuffer => 300,
            ResourceKind::StructuredBuffer => 250,
            ResourceKind::SampledTexture => 200,
            ResourceKind::Window => 150,
        };
        recency_weight + freq_weight + xfer_cost_bonus + kind_bonus
    }
}

/// Telemetry counters logged with `[XUMA-UMA]`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TelemetrySnapshot {
    pub(crate) mode: &'static str,
    pub(crate) effective_mode: &'static str,
    pub(crate) vram_used_mb: u64,
    pub(crate) vram_budget_mb: u64,
    pub(crate) shared_used_mb: u64,
    pub(crate) process_ram_mb: u64,
    pub(crate) hot_count: u64,
    pub(crate) hot_bytes: u64,
    pub(crate) dynamic_count: u64,
    pub(crate) dynamic_bytes: u64,
    pub(crate) cold_count: u64,
    pub(crate) cold_bytes: u64,
    pub(crate) bytes_transferred: u64,
    pub(crate) transfers_count: u64,
    pub(crate) bytes_avoided: u64,
    pub(crate) gpu_upload_bytes: u64,
    pub(crate) copy_queue_bytes: u64,
    pub(crate) transfer_us: u64,
    pub(crate) fence_wait_us: u64,
    pub(crate) cache_hits: u64,
    pub(crate) cache_misses: u64,
    pub(crate) evictions: u64,
    pub(crate) alloc_failures: u64,
    pub(crate) controller_us: u64,
}

/// Core stateful XUMA Adaptive Memory Controller.
pub(crate) struct AdaptiveController {
    frame: u64,
    completed_fence: u64,
    vram_pressured: bool,
    budget: BudgetSnapshot,
    limits: BudgetLimits,
    gpu_upload_live_bytes: u64,
    resources: HashMap<u64, ResourceRecord>,
    // Rolling interval telemetry counters
    bytes_transferred: u64,
    transfers_count: u64,
    bytes_avoided: u64,
    gpu_upload_bytes: u64,
    copy_queue_bytes: u64,
    transfer_us: u64,
    fence_wait_us: u64,
    cache_hits: u64,
    cache_misses: u64,
    evictions: u64,
    alloc_failures: u64,
    controller_us: u64,
    last_log: Instant,
}

impl AdaptiveController {
    pub(crate) fn new() -> Self {
        let snap = BudgetSnapshot::default();
        let limits = compute_budget_limits(XamcMode::Auto, &snap);
        Self {
            frame: 0,
            completed_fence: 0,
            vram_pressured: false,
            budget: snap,
            limits,
            gpu_upload_live_bytes: 0,
            resources: HashMap::new(),
            bytes_transferred: 0,
            transfers_count: 0,
            bytes_avoided: 0,
            gpu_upload_bytes: 0,
            copy_queue_bytes: 0,
            transfer_us: 0,
            fence_wait_us: 0,
            cache_hits: 0,
            cache_misses: 0,
            evictions: 0,
            alloc_failures: 0,
            controller_us: 0,
            last_log: Instant::now(),
        }
    }

    /// Updates frame index, completed GPU fence, and dynamic DXGI budget snapshot.
    pub(crate) fn begin_frame(&mut self, requested_mode: XamcMode, frame: u64, completed_fence: u64, snap: BudgetSnapshot) {
        let began = Instant::now();
        self.frame = frame;
        self.completed_fence = completed_fence.max(self.completed_fence);
        self.budget = snap;
        self.limits = compute_budget_limits(requested_mode, &snap);

        // Schmitt-trigger hysteresis for VRAM pressure.
        if self.limits.effective_mode == XamcMode::Compatibility || self.limits.hard_limit_bytes == 0 {
            self.vram_pressured = false;
        } else if snap.dxgi_local_usage_bytes >= self.limits.hard_limit_bytes {
            self.vram_pressured = true;
        } else if snap.dxgi_local_usage_bytes <= self.limits.release_limit_bytes {
            self.vram_pressured = false;
        }

        // Decay EMAs and reclassify tiers cleanly.
        self.reclassify_all();
        self.controller_us = self.controller_us.saturating_add(began.elapsed().as_micros() as u64);
    }

    pub(crate) fn limits(&self) -> BudgetLimits {
        self.limits
    }

    pub(crate) fn is_vram_pressured(&self) -> bool {
        self.vram_pressured
    }

    pub(crate) fn register(
        &mut self,
        id: u64,
        kind: ResourceKind,
        size_bytes: u64,
        placement: Placement,
        gpu_written: bool,
    ) {
        if placement == Placement::GpuUploadBar {
            self.gpu_upload_live_bytes = self.gpu_upload_live_bytes.saturating_add(size_bytes);
        }
        let rec = ResourceRecord::new(id, kind, size_bytes, placement, gpu_written, self.frame);
        self.resources.insert(id, rec);
    }

    pub(crate) fn unregister(&mut self, id: u64) {
        if let Some(rec) = self.resources.remove(&id)
            && rec.placement == Placement::GpuUploadBar
        {
            self.gpu_upload_live_bytes = self.gpu_upload_live_bytes.saturating_sub(rec.size_bytes);
        }
    }

    /// Records a resource access and updates its in-flight GPU fence.
    pub(crate) fn record_access(&mut self, id: u64, fence: u64) {
        if let Some(rec) = self.resources.get_mut(&id) {
            rec.last_access_frame = self.frame;
            rec.access_ema_x100 = ((rec.access_ema_x100 * 3 + 400) / 4).min(2000);
            rec.in_flight_fence = rec.in_flight_fence.max(fence);
            Self::classify_record(rec, self.frame, self.vram_pressured);
        }
    }

    /// Records a CPU modification of `[offset, offset + len)` on `id`.
    pub(crate) fn record_cpu_write(&mut self, id: u64, offset: u64, len: u64, coalesce_gap: u64) {
        if let Some(rec) = self.resources.get_mut(&id) {
            rec.last_dirty_frame = self.frame;
            rec.dirty_ema_x100 = ((rec.dirty_ema_x100 * 3 + 400) / 4).min(2000);
            rec.dirty.mark(offset, len, coalesce_gap);
            Self::classify_record(rec, self.frame, self.vram_pressured);
        }
    }

    /// Records a buffer/allocation pool reuse hit or miss.
    pub(crate) fn record_cache_lookup(&mut self, id: Option<u64>, hit: bool) {
        if hit {
            self.cache_hits += 1;
            if let Some(id) = id
                && let Some(rec) = self.resources.get_mut(&id)
            {
                rec.reuse_count = rec.reuse_count.saturating_add(1);
            }
        } else {
            self.cache_misses += 1;
        }
    }

    pub(crate) fn record_transfer_metrics(&mut self, route: TransferRoute, bytes: u64, avoided: u64, elapsed_us: u64) {
        self.bytes_transferred = self.bytes_transferred.saturating_add(bytes);
        self.transfers_count = self.transfers_count.saturating_add(1);
        self.bytes_avoided = self.bytes_avoided.saturating_add(avoided);
        self.transfer_us = self.transfer_us.saturating_add(elapsed_us);
        match route {
            TransferRoute::GpuUploadHeap => self.gpu_upload_bytes = self.gpu_upload_bytes.saturating_add(bytes),
            TransferRoute::AsyncCopyQueue => self.copy_queue_bytes = self.copy_queue_bytes.saturating_add(bytes),
            TransferRoute::ConventionalDirect => {}
        }
    }

    pub(crate) fn record_fence_wait_us(&mut self, us: u64) {
        self.fence_wait_us = self.fence_wait_us.saturating_add(us);
    }

    pub(crate) fn record_alloc_failure(&mut self) {
        self.alloc_failures = self.alloc_failures.saturating_add(1);
    }

    /// Decides the optimal transfer route for an upload of `size_bytes`.
    /// Never routes textures, render targets, or GPU-written buffers to `GPU_UPLOAD`.
    pub(crate) fn route_transfer(&self, kind: ResourceKind, size_bytes: u64, gpu_written: bool) -> TransferRoute {
        if self.limits.effective_mode == XamcMode::Compatibility || size_bytes == 0 {
            return TransferRoute::ConventionalDirect;
        }
        // Check GPU Upload Heap eligibility:
        // 1. Hardware supports GPUUploadHeapSupported
        // 2. Resource kind is CPU-write-only buffer (never textures/RTs/depth)
        // 3. Not written by GPU shaders (avoids slow WC PCIe CPU readbacks)
        // 4. Local VRAM usage + size stays under XAMC soft_limit AND BAR cap
        let within_vram = self.budget.dxgi_local_usage_bytes.saturating_add(size_bytes) <= self.limits.soft_limit_bytes;
        let within_bar_cap = self.gpu_upload_live_bytes.saturating_add(size_bytes) <= self.limits.gpu_upload_cap_bytes;
        if self.budget.gpu_upload_supported
            && kind.gpu_upload_eligible()
            && !gpu_written
            && !self.vram_pressured
            && within_vram
            && within_bar_cap
            && size_bytes <= 16 * MIB
        {
            return TransferRoute::GpuUploadHeap;
        }
        // Large staging transfers benefit from async COPY queue overlap when above threshold.
        if size_bytes >= self.limits.copy_queue_min_bytes && size_bytes <= 512 * MIB {
            return TransferRoute::AsyncCopyQueue;
        }
        TransferRoute::ConventionalDirect
    }

    /// Selects safe eviction candidates to reclaim at least `bytes_needed`.
    /// Guarantees:
    /// - NEVER selects a resource whose `in_flight_fence > completed_fence`.
    /// - NEVER selects `RenderTarget` or `DepthStencil`.
    /// - Evicts lowest-priority `Cold` resources first (oldest / least accessed).
    pub(crate) fn select_evictions(&mut self, bytes_needed: u64) -> Vec<u64> {
        if bytes_needed == 0 || self.limits.effective_mode == XamcMode::Compatibility {
            return Vec::new();
        }
        let mut candidates: Vec<(u64, u64, u64)> = self
            .resources
            .values()
            .filter(|r| {
                r.placement != Placement::SystemRam
                    && !r.kind.non_evictable()
                    && r.in_flight_fence <= self.completed_fence
                    && r.tier == Tier::Cold
            })
            .map(|r| (r.priority_score(self.frame), r.size_bytes, r.id))
            .collect();

        // Lowest priority score first.
        candidates.sort_unstable_by_key(|c| c.0);

        let mut chosen = Vec::new();
        let mut reclaimed = 0u64;
        for (_, size, id) in candidates {
            chosen.push(id);
            reclaimed = reclaimed.saturating_add(size);
            if let Some(rec) = self.resources.get_mut(&id) {
                if rec.placement == Placement::GpuUploadBar {
                    self.gpu_upload_live_bytes = self.gpu_upload_live_bytes.saturating_sub(rec.size_bytes);
                }
                rec.placement = Placement::SystemRam;
            }
            self.evictions += 1;
            if reclaimed >= bytes_needed {
                break;
            }
        }
        chosen
    }

    pub(crate) fn tier_of(&self, id: u64) -> Option<Tier> {
        self.resources.get(&id).map(|r| r.tier)
    }

    fn reclassify_all(&mut self) {
        let frame = self.frame;
        let pressured = self.vram_pressured;
        for rec in self.resources.values_mut() {
            // Gentle per-frame EMA decay when not touched on this frame.
            if rec.last_access_frame < frame {
                rec.access_ema_x100 = (rec.access_ema_x100 * 7) / 8;
            }
            if rec.last_dirty_frame < frame {
                rec.dirty_ema_x100 = (rec.dirty_ema_x100 * 7) / 8;
            }
            Self::classify_record(rec, frame, pressured);
        }
    }

    fn classify_record(rec: &mut ResourceRecord, current_frame: u64, vram_pressured: bool) {
        if rec.kind.non_evictable() {
            rec.tier = Tier::Hot;
            return;
        }
        let access_age = current_frame.saturating_sub(rec.last_access_frame);
        let dirty_age = current_frame.saturating_sub(rec.last_dirty_frame);
        let cold_age = if vram_pressured { 45 } else { 120 };

        // DYNAMIC: CPU write-only buffer modified frequently & recently.
        if rec.kind.gpu_upload_eligible()
            && !rec.gpu_written
            && rec.dirty_ema_x100 >= 120
            && dirty_age <= 10
        {
            rec.tier = Tier::Dynamic;
            return;
        }
        // HOT: frequently accessed and recently used.
        if rec.access_ema_x100 >= 150 && access_age <= 30 {
            rec.tier = Tier::Hot;
            return;
        }
        // COLD: stale or low access frequency.
        if access_age > cold_age || rec.access_ema_x100 < 50 {
            rec.tier = Tier::Cold;
        } else {
            rec.tier = Tier::Hot;
        }
    }

    /// Produces a snapshot of current `[XUMA-UMA]` metrics.
    pub(crate) fn snapshot(&self, requested: XamcMode) -> TelemetrySnapshot {
        let (mut hot_c, mut hot_b, mut dyn_c, mut dyn_b, mut cold_c, mut cold_b) = (0, 0, 0, 0, 0, 0);
        for rec in self.resources.values() {
            match rec.tier {
                Tier::Hot => {
                    hot_c += 1;
                    hot_b += rec.size_bytes;
                }
                Tier::Dynamic => {
                    dyn_c += 1;
                    dyn_b += rec.size_bytes;
                }
                Tier::Cold => {
                    cold_c += 1;
                    cold_b += rec.size_bytes;
                }
            }
        }
        TelemetrySnapshot {
            mode: requested.as_str(),
            effective_mode: self.limits.effective_mode.as_str(),
            vram_used_mb: self.budget.dxgi_local_usage_bytes >> 20,
            vram_budget_mb: self.budget.dxgi_local_budget_bytes >> 20,
            shared_used_mb: self.budget.dxgi_shared_usage_bytes >> 20,
            process_ram_mb: self.budget.process_ram_bytes >> 20,
            hot_count: hot_c,
            hot_bytes: hot_b,
            dynamic_count: dyn_c,
            dynamic_bytes: dyn_b,
            cold_count: cold_c,
            cold_bytes: cold_b,
            bytes_transferred: self.bytes_transferred,
            transfers_count: self.transfers_count,
            bytes_avoided: self.bytes_avoided,
            gpu_upload_bytes: self.gpu_upload_bytes,
            copy_queue_bytes: self.copy_queue_bytes,
            transfer_us: self.transfer_us,
            fence_wait_us: self.fence_wait_us,
            cache_hits: self.cache_hits,
            cache_misses: self.cache_misses,
            evictions: self.evictions,
            alloc_failures: self.alloc_failures,
            controller_us: self.controller_us,
        }
    }

    /// Emits a `[XUMA-UMA]` log line every 5 seconds and resets interval counters.
    pub(crate) fn log_if_due(&mut self, requested: XamcMode) {
        if self.last_log.elapsed().as_secs() < 5 {
            return;
        }
        self.last_log = Instant::now();
        let s = self.snapshot(requested);
        let total_cache = (s.cache_hits + s.cache_misses).max(1);
        let hit_pct = (s.cache_hits as f64) * 100.0 / (total_cache as f64);
        tracing::info!(
            "[XUMA-UMA] mode={}({}) vram={}/{}MB shared={}MB ram={}MB | \
             tiers HOT={}/{}MB DYN={}/{}MB COLD={}/{}MB | \
             xfer={:.1}MB({}) avoided={:.1}MB gpu_upload={:.1}MB copyq={:.1}MB \
             xfer_ms={:.2} fence_wait_ms={:.2} | cache_hit={:.1}%({}/{}) \
             evicted={} alloc_fail={} ctrl_us={}",
            s.mode,
            s.effective_mode,
            s.vram_used_mb,
            s.vram_budget_mb,
            s.shared_used_mb,
            s.process_ram_mb,
            s.hot_count,
            s.hot_bytes >> 20,
            s.dynamic_count,
            s.dynamic_bytes >> 20,
            s.cold_count,
            s.cold_bytes >> 20,
            s.bytes_transferred as f64 / MIB as f64,
            s.transfers_count,
            s.bytes_avoided as f64 / MIB as f64,
            s.gpu_upload_bytes as f64 / MIB as f64,
            s.copy_queue_bytes as f64 / MIB as f64,
            s.transfer_us as f64 / 1000.0,
            s.fence_wait_us as f64 / 1000.0,
            hit_pct,
            s.cache_hits,
            total_cache,
            s.evictions,
            s.alloc_failures,
            s.controller_us,
        );
        self.bytes_transferred = 0;
        self.transfers_count = 0;
        self.bytes_avoided = 0;
        self.gpu_upload_bytes = 0;
        self.copy_queue_bytes = 0;
        self.transfer_us = 0;
        self.fence_wait_us = 0;
        self.cache_hits = 0;
        self.cache_misses = 0;
        self.evictions = 0;
        self.controller_us = 0;
    }
}

/// Process-wide singleton controller (acquired only at coarse frame/allocation seams).
static CONTROLLER: Mutex<Option<AdaptiveController>> = Mutex::new(None);

pub(crate) fn with_controller<R>(f: impl FnOnce(&mut AdaptiveController) -> R) -> R {
    let mut guard = CONTROLLER.lock().unwrap_or_else(|e| e.into_inner());
    let ctrl = guard.get_or_insert_with(AdaptiveController::new);
    f(ctrl)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtx_4060_ti_snap(used_mb: u64, gpu_upload_supported: bool) -> BudgetSnapshot {
        BudgetSnapshot {
            dxgi_local_budget_bytes: 6_800 * MIB,
            dxgi_local_usage_bytes: used_mb * MIB,
            dxgi_shared_budget_bytes: 16_384 * MIB,
            dxgi_shared_usage_bytes: 4_000 * MIB,
            process_ram_bytes: 20_000 * MIB,
            gpu_upload_supported,
        }
    }

    #[test]
    fn budget_limits_reserve_os_margin_and_never_use_full_vram() {
        let snap = rtx_4060_ti_snap(4_000, true);
        let bal = compute_budget_limits(XamcMode::Auto, &snap);
        assert_eq!(bal.effective_mode, XamcMode::Balanced);
        assert!(bal.os_margin_bytes >= 512 * MIB);
        assert!(bal.effective_budget_bytes < snap.dxgi_local_budget_bytes);
        assert!(bal.soft_limit_bytes < bal.hard_limit_bytes);
        assert!(bal.hard_limit_bytes < bal.effective_budget_bytes);
        assert!(bal.release_limit_bytes < bal.soft_limit_bytes);

        let high_vram = BudgetSnapshot {
            dxgi_local_budget_bytes: 15_000 * MIB,
            ..snap
        };
        let perf = compute_budget_limits(XamcMode::Auto, &high_vram);
        assert_eq!(perf.effective_mode, XamcMode::Performance);
        assert!(perf.soft_limit_bytes > bal.soft_limit_bytes);
    }

    #[test]
    fn classification_uses_multifactor_signals_not_size_alone() {
        let mut ctrl = AdaptiveController::new();
        ctrl.begin_frame(XamcMode::Balanced, 1, 0, rtx_4060_ti_snap(3_500, true));

        // 1) Small RenderTarget -> always HOT
        ctrl.register(1, ResourceKind::RenderTarget, 2 * MIB, Placement::LocalVram, true);
        // 2) Large texture never accessed again -> COLD
        ctrl.register(2, ResourceKind::SampledTexture, 32 * MIB, Placement::LocalVram, false);
        // 3) CPU write-only constant buffer written frequently -> DYNAMIC
        ctrl.register(3, ResourceKind::ConstantBuffer, 4 * MIB, Placement::LocalVram, false);
        // 4) Small texture accessed every frame -> HOT (proves size alone does not decide)
        ctrl.register(4, ResourceKind::SampledTexture, 256 * 1024, Placement::LocalVram, false);

        for f in 2..=10 {
            ctrl.begin_frame(XamcMode::Balanced, f, f, rtx_4060_ti_snap(3_500, true));
            ctrl.record_access(4, f);
            ctrl.record_cpu_write(3, 0, 4096, 256);
        }
        // Advance far enough that idle resource #2 decays to COLD
        for f in 11..=140 {
            ctrl.begin_frame(XamcMode::Balanced, f, f, rtx_4060_ti_snap(3_500, true));
            ctrl.record_access(4, f);
            ctrl.record_cpu_write(3, 0, 4096, 256);
        }

        assert_eq!(ctrl.tier_of(1), Some(Tier::Hot));
        assert_eq!(ctrl.tier_of(2), Some(Tier::Cold));
        assert_eq!(ctrl.tier_of(3), Some(Tier::Dynamic));
        assert_eq!(ctrl.tier_of(4), Some(Tier::Hot));
    }

    #[test]
    fn priority_updates_promote_cold_to_hot_and_demote_stale_hot_to_cold() {
        let mut ctrl = AdaptiveController::new();
        ctrl.begin_frame(XamcMode::Balanced, 1, 0, rtx_4060_ti_snap(3_500, true));
        ctrl.register(10, ResourceKind::SampledTexture, 4 * MIB, Placement::LocalVram, false);

        // Promote to HOT
        for f in 2..=8 {
            ctrl.begin_frame(XamcMode::Balanced, f, f, rtx_4060_ti_snap(3_500, true));
            ctrl.record_access(10, f);
        }
        assert_eq!(ctrl.tier_of(10), Some(Tier::Hot));

        // Leave untouched -> demotes to COLD
        for f in 9..=150 {
            ctrl.begin_frame(XamcMode::Balanced, f, f, rtx_4060_ti_snap(3_500, true));
        }
        assert_eq!(ctrl.tier_of(10), Some(Tier::Cold));

        // Touch repeatedly again -> promotes back to HOT
        for f in 151..=156 {
            ctrl.begin_frame(XamcMode::Balanced, f, f, rtx_4060_ti_snap(3_500, true));
            ctrl.record_access(10, f);
        }
        assert_eq!(ctrl.tier_of(10), Some(Tier::Hot));
    }

    #[test]
    fn eviction_respects_gpu_fences_and_never_evicts_in_flight_or_render_targets() {
        let mut ctrl = AdaptiveController::new();
        ctrl.begin_frame(XamcMode::Balanced, 1, 10, rtx_4060_ti_snap(5_800, true));

        // RenderTarget: never evictable
        ctrl.register(1, ResourceKind::RenderTarget, 16 * MIB, Placement::LocalVram, true);
        // Cold texture STILL IN FLIGHT on GPU (fence 25 > completed 10)
        ctrl.register(2, ResourceKind::SampledTexture, 16 * MIB, Placement::LocalVram, false);
        ctrl.record_access(2, 25);
        // Cold texture SAFE to evict (fence 8 <= completed 10)
        ctrl.register(3, ResourceKind::SampledTexture, 16 * MIB, Placement::LocalVram, false);
        ctrl.record_access(3, 8);

        // Age both #2 and #3 into Cold while completed_fence stays at 10
        for f in 2..=140 {
            ctrl.begin_frame(XamcMode::Balanced, f, 10, rtx_4060_ti_snap(5_800, true));
        }
        assert_eq!(ctrl.tier_of(2), Some(Tier::Cold));
        assert_eq!(ctrl.tier_of(3), Some(Tier::Cold));

        let evicted = ctrl.select_evictions(32 * MIB);
        assert_eq!(evicted, vec![3], "must evict only completed-fence COLD resource #3");

        // Once GPU fence advances past 25, #2 becomes safe to evict
        ctrl.begin_frame(XamcMode::Balanced, 141, 25, rtx_4060_ti_snap(5_800, true));
        let evicted_after = ctrl.select_evictions(16 * MIB);
        assert_eq!(evicted_after, vec![2]);
    }

    #[test]
    fn dirty_range_tracker_coalesces_and_avoids_redundant_full_copies() {
        let mut tracker = DirtyRangeTracker::default();
        tracker.mark(1024, 512, 256);
        tracker.mark(1600, 512, 256); // gap = 64 <= 256 -> merges into [1024, 2112)
        tracker.mark(8192, 1024, 256); // disjoint -> stays separate

        let (ranges, avoided) = tracker.take(65_536);
        assert_eq!(ranges, vec![(1024, 2112), (8192, 9216)]);
        assert_eq!(avoided, 65_536 - (1088 + 1024));
        assert!(tracker.is_empty());
    }

    #[test]
    fn gpu_upload_routing_and_fallbacks_when_unsupported_or_compatibility() {
        let mut ctrl = AdaptiveController::new();

        // 1) ReBAR supported, low VRAM usage -> CPU-write-only buffer uses GPU_UPLOAD,
        //    but GPU-written buffer and textures NEVER use GPU_UPLOAD.
        ctrl.begin_frame(XamcMode::Balanced, 1, 1, rtx_4060_ti_snap(3_000, true));
        assert_eq!(ctrl.route_transfer(ResourceKind::ConstantBuffer, 1 * MIB, false), TransferRoute::GpuUploadHeap);
        assert_eq!(ctrl.route_transfer(ResourceKind::ConstantBuffer, 1 * MIB, true), TransferRoute::ConventionalDirect);
        assert_eq!(ctrl.route_transfer(ResourceKind::SampledTexture, 1 * MIB, false), TransferRoute::ConventionalDirect);
        assert_eq!(ctrl.route_transfer(ResourceKind::RenderTarget, 1 * MIB, false), TransferRoute::ConventionalDirect);
        // Large upload over Copy Queue threshold when GPU_UPLOAD cap/size exceeded -> AsyncCopyQueue
        assert_eq!(ctrl.route_transfer(ResourceKind::StructuredBuffer, 24 * MIB, false), TransferRoute::AsyncCopyQueue);

        // 2) GPUUploadHeapSupported == false -> clean fallback
        ctrl.begin_frame(XamcMode::Balanced, 2, 2, rtx_4060_ti_snap(3_000, false));
        assert_eq!(ctrl.route_transfer(ResourceKind::ConstantBuffer, 1 * MIB, false), TransferRoute::ConventionalDirect);

        // 3) Mode::Compatibility -> always ConventionalDirect
        ctrl.begin_frame(XamcMode::Compatibility, 3, 3, rtx_4060_ti_snap(3_000, true));
        assert_eq!(ctrl.route_transfer(ResourceKind::ConstantBuffer, 1 * MIB, false), TransferRoute::ConventionalDirect);
        assert_eq!(ctrl.route_transfer(ResourceKind::StructuredBuffer, 24 * MIB, false), TransferRoute::ConventionalDirect);
    }

    #[test]
    fn reuse_and_telemetry_counters_track_hits_misses_and_tiers() {
        let mut ctrl = AdaptiveController::new();
        ctrl.begin_frame(XamcMode::Balanced, 1, 1, rtx_4060_ti_snap(4_200, true));
        ctrl.register(7, ResourceKind::ConstantBuffer, 2 * MIB, Placement::GpuUploadBar, false);
        ctrl.record_cache_lookup(Some(7), true);
        ctrl.record_cache_lookup(Some(7), true);
        ctrl.record_cache_lookup(None, false);
        ctrl.record_transfer_metrics(TransferRoute::GpuUploadHeap, 512 * 1024, 1_536 * 1024, 180);
        ctrl.record_fence_wait_us(90);

        let snap = ctrl.snapshot(XamcMode::Balanced);
        assert_eq!(snap.cache_hits, 2);
        assert_eq!(snap.cache_misses, 1);
        assert_eq!(snap.gpu_upload_bytes, 512 * 1024);
        assert_eq!(snap.bytes_avoided, 1_536 * 1024);
        assert_eq!(snap.fence_wait_us, 90);
        assert_eq!(snap.vram_used_mb, 4_200);
        assert_eq!(snap.vram_budget_mb, 6_800);
    }
}
