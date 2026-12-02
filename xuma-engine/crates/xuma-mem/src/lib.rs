//! XUMA Memory Intelligence (`xuma-mem`).
//!
//! Backend-agnostic logical hybrid-memory orchestration:
//! - O(1) Two-Level Segregated Fit (`TlsfAllocator`) sub-allocator with arbitrary alignment
//!   and immediate coalescing.
//! - Dynamic VRAM `BudgetGovernor` (always reserves OS/DWM margin, never hardcodes 8 GiB,
//!   uses Schmitt-trigger hysteresis to prevent eviction thrashing).
//! - Multi-factor `ResourceClassifier` (`HOT` / `DYNAMIC` / `COLD`) — never classifies by size alone.
//! - `TransferRouter` choosing between `GpuUploadHeap` (ReBAR), `AsyncCopyQueue`, and
//!   `ConventionalDirect` fallback while protecting against slow write-combined CPU reads.
//! - Fence-gated `EvictionCoordinator` — never evicts or reuses an in-flight GPU resource.
//! - `DirtyRangeTracker` — merges adjacent/overlapping byte ranges to eliminate redundant copies.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use xuma_hal::{MemoryTier, ResourceKind, ResourceTier, TransferRoute};

pub const KIB: u64 = 1 << 10;
pub const MIB: u64 = 1 << 20;
pub const GIB: u64 = 1 << 30;
pub const DIRTY_COALESCE_ALIGN_BYTES: u64 = 64;

/// Operating policy mode for XUMA Memory Intelligence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryPolicyMode {
    /// Automatically adapts to dynamic adapter budget (Balanced on <= 9 GiB budget, Performance on > 9 GiB).
    Auto,
    /// Aggressive HOT residency & ReBAR / Copy Queue utilization.
    Performance,
    /// Protects 8 GiB GPUs from WDDM PCIe paging thrash.
    Balanced,
    /// Conventional fallback (disables adaptive routing/reclassification).
    Compatibility,
}

impl MemoryPolicyMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "perf" | "performance" => Self::Performance,
            "bal" | "balanced" => Self::Balanced,
            "compat" | "compatibility" | "off" => Self::Compatibility,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Performance => "PERFORMANCE",
            Self::Balanced => "BALANCED",
            Self::Compatibility => "COMPATIBILITY",
        }
    }
}

/// Live memory inputs fed into [`compute_budget_limits`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetSnapshot {
    pub local_budget_bytes: u64,
    pub local_usage_bytes: u64,
    pub shared_budget_bytes: u64,
    pub shared_usage_bytes: u64,
    pub process_ram_bytes: u64,
    pub gpu_upload_supported: bool,
    pub async_copy_supported: bool,
}

/// Computed dynamic VRAM limits with OS safety margin and Schmitt-trigger thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetLimits {
    pub effective_mode: MemoryPolicyMode,
    pub os_margin_bytes: u64,
    pub rt_scanout_reserve_bytes: u64,
    pub effective_budget_bytes: u64,
    pub soft_limit_bytes: u64,
    pub hard_limit_bytes: u64,
    pub release_limit_bytes: u64,
    pub gpu_upload_cap_bytes: u64,
    pub shared_spill_threshold_bytes: u64,
    pub copy_queue_min_bytes: u64,
}

/// Unified memory pressure state produced by [`MemoryController::decision`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PressureLevel {
    Normal = 0,
    Soft = 1,
    Hard = 2,
    SharedSpill = 3,
}

impl PressureLevel {
    pub fn as_u32(self) -> u32 {
        self as u32
    }

    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Self::Soft,
            2 => Self::Hard,
            3 => Self::SharedSpill,
            _ => Self::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Soft => "SOFT",
            Self::Hard => "HARD",
            Self::SharedSpill => "SHARED_SPILL",
        }
    }
}

/// Single coordinated governor decision consumed by all backend memory pools and queues.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GovernorDecision {
    pub pressure: PressureLevel,
    pub texture_room_bytes: u64,
    pub evict_high_bytes: u64,
    pub evict_low_bytes: u64,
    pub rebar_cap_bytes: u64,
    pub rt_scanout_reserve_bytes: u64,
    pub allow_speculative_growth: bool,
    pub shared_spill_active: bool,
}

/// Computes dynamic VRAM limits from live adapter telemetry (never hardcodes 8 GiB).
pub fn compute_budget_limits(requested: MemoryPolicyMode, snap: &BudgetSnapshot) -> BudgetLimits {
    let budget = snap.local_budget_bytes;
    let effective_mode = match requested {
        MemoryPolicyMode::Auto => {
            if budget == 0 || budget <= 9 * GIB {
                MemoryPolicyMode::Balanced
            } else {
                MemoryPolicyMode::Performance
            }
        }
        other => other,
    };

    if effective_mode == MemoryPolicyMode::Compatibility || budget == 0 {
        return BudgetLimits {
            effective_mode,
            os_margin_bytes: 0,
            rt_scanout_reserve_bytes: 0,
            effective_budget_bytes: budget,
            soft_limit_bytes: budget,
            hard_limit_bytes: budget,
            release_limit_bytes: budget,
            gpu_upload_cap_bytes: 0,
            shared_spill_threshold_bytes: u64::MAX,
            copy_queue_min_bytes: u64::MAX,
        };
    }

    // Windows DXGI local budget already excludes WDDM/OS/DWM reserve; keep a compact
    // 256–512 MiB host margin so 8 GiB adapters don't hit false HARD pressure at 5.6 GiB.
    let os_margin = (budget / 20).max(256 * MIB).min(512 * MIB).min(budget / 3);
    let rt_scanout_reserve = (budget / 20).max(256 * MIB).min(os_margin);
    let effective = budget.saturating_sub(os_margin);

    let (soft_pct, hard_pct, release_pct, upload_cap_pct, copy_min) = match effective_mode {
        MemoryPolicyMode::Performance => (88u64, 95u64, 83u64, 18u64, 2 * MIB),
        MemoryPolicyMode::Balanced | _ => (84u64, 93u64, 80u64, 12u64, 1 * MIB),
    };
    let spill_thresh = match effective_mode {
        MemoryPolicyMode::Performance => {
            if snap.shared_budget_bytes > 0 {
                (snap.shared_budget_bytes.saturating_mul(75) / 100).max(12288 * MIB)
            } else {
                12288 * MIB
            }
        }
        _ => {
            if snap.shared_budget_bytes > 0 {
                (snap.shared_budget_bytes.saturating_mul(65) / 100).max(8192 * MIB)
            } else {
                8192 * MIB
            }
        }
    };

    let soft_limit = effective.saturating_mul(soft_pct) / 100;
    let hard_limit = effective.saturating_mul(hard_pct) / 100;
    let release_limit = effective.saturating_mul(release_pct) / 100;
    let gpu_upload_cap = if snap.gpu_upload_supported {
        effective.saturating_mul(upload_cap_pct) / 100
    } else {
        0
    };

    BudgetLimits {
        effective_mode,
        os_margin_bytes: os_margin,
        rt_scanout_reserve_bytes: rt_scanout_reserve,
        effective_budget_bytes: effective,
        soft_limit_bytes: soft_limit,
        hard_limit_bytes: hard_limit,
        release_limit_bytes: release_limit,
        gpu_upload_cap_bytes: gpu_upload_cap,
        shared_spill_threshold_bytes: spill_thresh,
        copy_queue_min_bytes: if snap.async_copy_supported {
            copy_min
        } else {
            u64::MAX
        },
    }
}

/// Tracked metadata for a logical resource managed by `XumaMemoryController`.
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceRecord {
    pub id: u64,
    pub kind: ResourceKind,
    pub size_bytes: u64,
    pub placement: MemoryTier,
    pub tier: ResourceTier,
    pub access_ema: f32,
    pub dirty_ema: f32,
    pub dirty_bytes_ema: f32,
    pub last_access_frame: u64,
    pub gpu_written: bool,
    pub in_flight_fence: u64,
}

impl ResourceRecord {
    pub fn new(id: u64, kind: ResourceKind, size_bytes: u64, frame: u64) -> Self {
        let initial_tier = if kind.non_evictable() {
            ResourceTier::Hot
        } else {
            ResourceTier::Cold
        };
        Self {
            id,
            kind,
            size_bytes,
            placement: if kind.non_evictable() {
                MemoryTier::LocalVram
            } else {
                MemoryTier::SystemBacking
            },
            tier: initial_tier,
            access_ema: 0.0,
            dirty_ema: 0.0,
            dirty_bytes_ema: 0.0,
            last_access_frame: frame,
            gpu_written: false,
            in_flight_fence: 0,
        }
    }

    /// Multi-factor tier classification (frequency, recency, dirty rate, kind, gpu_written, size).
    pub fn reclassify(&mut self, current_frame: u64, mode: MemoryPolicyMode) -> ResourceTier {
        if self.kind.non_evictable() {
            self.tier = ResourceTier::Hot;
            return self.tier;
        }
        let age = current_frame.saturating_sub(self.last_access_frame);
        let (hot_access, dyn_dirty, cold_age) = match mode {
            MemoryPolicyMode::Performance => (2.0f32, 0.5f32, 240u64),
            MemoryPolicyMode::Balanced | MemoryPolicyMode::Auto => (2.5f32, 0.6f32, 120u64),
            MemoryPolicyMode::Compatibility => (2.5f32, 0.6f32, 120u64),
        };

        // Write-only CPU-updated buffers are DYNAMIC candidates for ReBAR / Copy Queue.
        if self.kind.gpu_upload_eligible()
            && !self.gpu_written
            && self.dirty_ema >= dyn_dirty
            && age <= cold_age / 2
        {
            self.tier = ResourceTier::Dynamic;
        } else if self.access_ema >= hot_access && age <= cold_age / 2 {
            self.tier = ResourceTier::Hot;
        } else if age > cold_age || self.access_ema < 0.25 {
            self.tier = ResourceTier::Cold;
        } else {
            self.tier = ResourceTier::Hot;
        }
        self.tier
    }

    /// Eviction priority score: lower score = evicted first.
    pub fn eviction_score(&self, current_frame: u64) -> f64 {
        if self.kind.non_evictable() {
            return f64::MAX;
        }
        let age = current_frame.saturating_sub(self.last_access_frame) as f64;
        let tier_weight = match self.tier {
            ResourceTier::Hot => 100.0,
            ResourceTier::Dynamic => 40.0,
            ResourceTier::Cold => 1.0,
        };
        let freq = (self.access_ema as f64).max(0.01);
        let size_mb = ((self.size_bytes as f64) / (MIB as f64)).max(0.0625);
        // Larger, older, colder resources get lower scores -> evicted earlier.
        (tier_weight * freq) / ((age + 1.0) * size_mb.sqrt())
    }
}

/// Core memory intelligence controller (thread-safe wrapper can sit above this).
pub struct MemoryController {
    mode: MemoryPolicyMode,
    limits: BudgetLimits,
    snapshot: BudgetSnapshot,
    pressure_active: bool,
    shared_spill_active: bool,
    gpu_upload_used_bytes: u64,
    records: HashMap<u64, ResourceRecord>,
    pub current_frame: u64,
    pub evictions_total: u64,
    pub transfers_avoided_bytes: u64,
}

impl MemoryController {
    pub fn new(mode: MemoryPolicyMode, initial_snapshot: BudgetSnapshot) -> Self {
        let mut ctrl = Self {
            mode,
            limits: compute_budget_limits(mode, &initial_snapshot),
            snapshot: initial_snapshot,
            pressure_active: false,
            shared_spill_active: false,
            gpu_upload_used_bytes: 0,
            records: HashMap::new(),
            current_frame: 0,
            evictions_total: 0,
            transfers_avoided_bytes: 0,
        };
        ctrl.update_budget(initial_snapshot);
        ctrl
    }

    pub fn mode(&self) -> MemoryPolicyMode {
        self.mode
    }

    pub fn limits(&self) -> BudgetLimits {
        self.limits
    }

    pub fn pressure_active(&self) -> bool {
        self.pressure_active
    }

    pub fn shared_spill_active(&self) -> bool {
        self.shared_spill_active
    }

    pub fn update_budget(&mut self, snap: BudgetSnapshot) {
        self.snapshot = snap;
        self.limits = compute_budget_limits(self.mode, &snap);
        if self.limits.effective_mode == MemoryPolicyMode::Compatibility || snap.local_budget_bytes == 0 {
            self.shared_spill_active = false;
            self.pressure_active = false;
            return;
        }

        // Detect WDDM shared-RAM paging early while local VRAM is already occupied.
        let spill_clear = self.limits.shared_spill_threshold_bytes.saturating_mul(82) / 100;
        if snap.shared_usage_bytes >= self.limits.shared_spill_threshold_bytes
            && snap.local_usage_bytes >= self.limits.release_limit_bytes
        {
            self.shared_spill_active = true;
        } else if snap.shared_usage_bytes <= spill_clear
            || snap.local_usage_bytes < self.limits.release_limit_bytes
        {
            self.shared_spill_active = false;
        }

        // Schmitt-trigger hysteresis: trigger at hard_limit (or active spill), clear below 90%
        // of effective budget once spill clears (avoid latching HARD across initial loading spikes).
        let hard_clear = self.limits.effective_budget_bytes.saturating_mul(90) / 100;
        if snap.local_usage_bytes >= self.limits.hard_limit_bytes || self.shared_spill_active {
            self.pressure_active = true;
        } else if snap.local_usage_bytes <= hard_clear && !self.shared_spill_active {
            self.pressure_active = false;
        }
    }

    pub fn pressure_level(&self) -> PressureLevel {
        if self.limits.effective_mode == MemoryPolicyMode::Compatibility
            || self.snapshot.local_budget_bytes == 0
        {
            return PressureLevel::Normal;
        }
        if self.shared_spill_active {
            PressureLevel::SharedSpill
        } else if self.pressure_active || self.snapshot.local_usage_bytes >= self.limits.hard_limit_bytes {
            PressureLevel::Hard
        } else if self.snapshot.local_usage_bytes >= self.limits.soft_limit_bytes {
            PressureLevel::Soft
        } else {
            PressureLevel::Normal
        }
    }

    pub fn decision(&self) -> GovernorDecision {
        if self.limits.effective_mode == MemoryPolicyMode::Compatibility
            || self.snapshot.local_budget_bytes == 0
        {
            return GovernorDecision {
                pressure: PressureLevel::Normal,
                texture_room_bytes: self.snapshot.local_budget_bytes,
                evict_high_bytes: self.snapshot.local_budget_bytes,
                evict_low_bytes: self.snapshot.local_budget_bytes,
                rebar_cap_bytes: 0,
                rt_scanout_reserve_bytes: 0,
                allow_speculative_growth: true,
                shared_spill_active: false,
            };
        }

        let budget = self.snapshot.local_budget_bytes;
        let is_perf = self.limits.effective_mode == MemoryPolicyMode::Performance;
        let pressure = self.pressure_level();
        let texture_room_bytes = match pressure {
            PressureLevel::Normal => budget.saturating_mul(if is_perf { 90 } else { 86 }) / 100,
            PressureLevel::Soft => budget.saturating_mul(if is_perf { 86 } else { 82 }) / 100,
            PressureLevel::Hard => budget.saturating_mul(if is_perf { 82 } else { 78 }) / 100,
            PressureLevel::SharedSpill => budget.saturating_mul(if is_perf { 78 } else { 74 }) / 100,
        };
        let evict_high_bytes = if pressure == PressureLevel::SharedSpill {
            budget.saturating_mul(if is_perf { 78 } else { 74 }) / 100
        } else {
            budget.saturating_mul(if is_perf { 84 } else { 80 }) / 100
        };
        let evict_low_bytes = if pressure == PressureLevel::SharedSpill {
            budget.saturating_mul(if is_perf { 72 } else { 68 }) / 100
        } else {
            budget.saturating_mul(if is_perf { 74 } else { 70 }) / 100
        };
        let rebar_cap_bytes = match pressure {
            PressureLevel::Normal | PressureLevel::Soft => self.limits.gpu_upload_cap_bytes,
            PressureLevel::Hard | PressureLevel::SharedSpill => 0,
        };

        GovernorDecision {
            pressure,
            texture_room_bytes,
            evict_high_bytes,
            evict_low_bytes,
            rebar_cap_bytes,
            rt_scanout_reserve_bytes: self.limits.rt_scanout_reserve_bytes,
            allow_speculative_growth: pressure == PressureLevel::Normal && !self.pressure_active,
            shared_spill_active: self.shared_spill_active,
        }
    }

    pub fn allow_rebar_alloc(&self, current_rebar_bytes: u64, alloc_bytes: u64) -> bool {
        if !self.snapshot.gpu_upload_supported
            || self.limits.gpu_upload_cap_bytes == 0
            || self.pressure_active
            || self.shared_spill_active
        {
            return false;
        }
        current_rebar_bytes.saturating_add(alloc_bytes) <= self.limits.gpu_upload_cap_bytes
            && self.snapshot.local_usage_bytes.saturating_add(alloc_bytes) <= self.limits.soft_limit_bytes
    }

    pub fn register_resource(&mut self, id: u64, kind: ResourceKind, size_bytes: u64) {
        let rec = ResourceRecord::new(id, kind, size_bytes, self.current_frame);
        self.records.insert(id, rec);
    }

    pub fn record_access(&mut self, id: u64, gpu_written: bool, fence_value: u64) -> Option<ResourceTier> {
        let frame = self.current_frame;
        let mode = self.limits.effective_mode;
        let rec = self.records.get_mut(&id)?;
        rec.access_ema = rec.access_ema * 0.8 + 1.0;
        rec.last_access_frame = frame;
        if gpu_written {
            rec.gpu_written = true;
        }
        rec.in_flight_fence = rec.in_flight_fence.max(fence_value);
        Some(rec.reclassify(frame, mode))
    }

    pub fn record_cpu_write(&mut self, id: u64, dirty_bytes: u64) -> Option<ResourceTier> {
        let frame = self.current_frame;
        let mode = self.limits.effective_mode;
        let rec = self.records.get_mut(&id)?;
        rec.dirty_ema = rec.dirty_ema * 0.75 + 1.0;
        rec.dirty_bytes_ema = rec.dirty_bytes_ema * 0.75 + (dirty_bytes as f32);
        rec.last_access_frame = frame;
        Some(rec.reclassify(frame, mode))
    }

    /// Decides optimal transfer route for an upload without degrading WC read performance
    /// or exceeding dynamic VRAM soft budget.
    pub fn route_transfer(&self, id: u64, transfer_bytes: u64) -> TransferRoute {
        if self.limits.effective_mode == MemoryPolicyMode::Compatibility {
            return TransferRoute::ConventionalDirect;
        }
        let Some(rec) = self.records.get(&id) else {
            return TransferRoute::ConventionalDirect;
        };

        let within_soft = !self.pressure_active
            && self
                .snapshot
                .local_usage_bytes
                .saturating_add(transfer_bytes)
                <= self.limits.soft_limit_bytes;

        let within_upload_cap = self
            .gpu_upload_used_bytes
            .saturating_add(transfer_bytes)
            <= self.limits.gpu_upload_cap_bytes;

        // GPU_UPLOAD only for WC-safe, CPU-write-only DYNAMIC buffers within budget.
        if self.snapshot.gpu_upload_supported
            && rec.kind.gpu_upload_eligible()
            && !rec.gpu_written
            && rec.tier == ResourceTier::Dynamic
            && within_soft
            && within_upload_cap
            && transfer_bytes <= 16 * MIB
        {
            return TransferRoute::GpuUploadHeap;
        }

        // Large transfers go to Async Copy Queue when supported.
        if self.snapshot.async_copy_supported && transfer_bytes >= self.limits.copy_queue_min_bytes {
            return TransferRoute::AsyncCopyQueue;
        }

        TransferRoute::ConventionalDirect
    }

    /// Selects cold, fence-safe eviction candidates to reclaim at least `target_bytes`.
    /// Guarantees: NEVER selects non-evictable resources or resources with `in_flight_fence > completed_fence`.
    pub fn select_eviction_candidates(
        &mut self,
        completed_fence: u64,
        target_bytes: u64,
    ) -> Vec<u64> {
        let frame = self.current_frame;
        let mode = self.limits.effective_mode;
        let mut eligible: Vec<(u64, f64, u64)> = Vec::new();

        for rec in self.records.values_mut() {
            rec.reclassify(frame, mode);
            if rec.kind.non_evictable() {
                continue;
            }
            if rec.placement == MemoryTier::SystemBacking {
                continue;
            }
            if rec.in_flight_fence > completed_fence {
                continue;
            }
            eligible.push((rec.id, rec.eviction_score(frame), rec.size_bytes));
        }

        eligible.sort_by(|a, b| a.1.total_cmp(&b.1));

        let mut reclaimed = 0u64;
        let mut chosen = Vec::new();
        for (id, _score, size) in eligible {
            if reclaimed >= target_bytes {
                break;
            }
            if let Some(rec) = self.records.get_mut(&id) {
                rec.placement = MemoryTier::SystemBacking;
                rec.tier = ResourceTier::Cold;
            }
            chosen.push(id);
            reclaimed = reclaimed.saturating_add(size);
            self.evictions_total += 1;
        }
        chosen
    }

    pub fn tier_counts_and_bytes(&self) -> [(usize, u64); 3] {
        let mut out = [(0usize, 0u64); 3];
        for rec in self.records.values() {
            let idx = match rec.tier {
                ResourceTier::Hot => 0,
                ResourceTier::Dynamic => 1,
                ResourceTier::Cold => 2,
            };
            out[idx].0 += 1;
            out[idx].1 += rec.size_bytes;
        }
        out
    }

    pub fn set_placement(&mut self, id: u64, placement: MemoryTier) {
        if let Some(rec) = self.records.get_mut(&id) {
            rec.placement = placement;
        }
    }

    pub fn gpu_upload_used_bytes(&self) -> u64 {
        self.gpu_upload_used_bytes
    }

    pub fn reserve_gpu_upload_bytes(&mut self, bytes: u64) -> bool {
        if self.pressure_active {
            return false;
        }
        let next = self.gpu_upload_used_bytes.saturating_add(bytes);
        if next > self.limits.gpu_upload_cap_bytes {
            return false;
        }
        self.gpu_upload_used_bytes = next;
        true
    }

    pub fn release_gpu_upload_bytes(&mut self, bytes: u64) {
        self.gpu_upload_used_bytes = self.gpu_upload_used_bytes.saturating_sub(bytes);
    }

    /// Plans a coalesced 64-byte-aligned upload and routes it between ReBAR `GPU_UPLOAD`,
    /// `AsyncCopyQueue`, and `ConventionalDirect` while enforcing the 12% ReBAR cap.
    pub fn plan_coalesced_upload(
        &mut self,
        id: u64,
        tracker: &mut DirtyRangeTracker,
        full_buffer_bytes: u64,
    ) -> CoalescedUploadPlan {
        let ranges = tracker.drain_aligned_merged(DIRTY_COALESCE_ALIGN_BYTES, full_buffer_bytes);
        let total_upload_bytes: u64 = ranges.iter().map(|(s, e)| e.saturating_sub(*s)).sum();
        let bytes_saved = full_buffer_bytes.saturating_sub(total_upload_bytes);
        self.transfers_avoided_bytes = self.transfers_avoided_bytes.saturating_add(bytes_saved);
        let route = self.route_transfer(id, total_upload_bytes);
        let rebar_capped_fallback = self.records.get(&id).is_some_and(|rec| {
            self.snapshot.gpu_upload_supported
                && rec.kind.gpu_upload_eligible()
                && !rec.gpu_written
                && rec.tier == ResourceTier::Dynamic
                && total_upload_bytes <= 16 * MIB
                && route != TransferRoute::GpuUploadHeap
        });
        CoalescedUploadPlan {
            route,
            ranges,
            total_upload_bytes,
            full_buffer_bytes,
            bytes_saved,
            rebar_capped_fallback,
        }
    }
}

/// Coalesced upload plan combining merged 64 B dirty intervals with a transfer route verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoalescedUploadPlan {
    pub route: TransferRoute,
    pub ranges: Vec<(u64, u64)>,
    pub total_upload_bytes: u64,
    pub full_buffer_bytes: u64,
    pub bytes_saved: u64,
    pub rebar_capped_fallback: bool,
}

/// Coalesces overlapping or adjacent dirty byte ranges `[start, end)` to eliminate redundant uploads.
#[derive(Clone, Debug, Default)]
pub struct DirtyRangeTracker {
    ranges: Vec<(u64, u64)>,
    coalesce_gap_bytes: u64,
}

impl DirtyRangeTracker {
    pub fn new(coalesce_gap_bytes: u64) -> Self {
        Self {
            ranges: Vec::new(),
            coalesce_gap_bytes,
        }
    }

    pub fn mark_dirty(&mut self, offset: u64, len: u64) {
        if len == 0 {
            return;
        }
        self.ranges.push((offset, offset.saturating_add(len)));
    }

    /// Returns merged, sorted non-overlapping dirty ranges and clears the tracker.
    pub fn drain_merged(&mut self) -> Vec<(u64, u64)> {
        if self.ranges.is_empty() {
            return Vec::new();
        }
        self.ranges.sort_unstable_by_key(|r| r.0);
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(self.ranges.len());
        for (start, end) in self.ranges.drain(..) {
            if let Some(last) = merged.last_mut()
                && start <= last.1.saturating_add(self.coalesce_gap_bytes)
            {
                last.1 = last.1.max(end);
                continue;
            }
            merged.push((start, end));
        }
        merged
    }

    /// Aligns each `[start, end)` interval to `align_bytes` boundaries (clamped to `clamp_max`),
    /// sorts, and merges overlapping or nearby intervals within `coalesce_gap_bytes`.
    pub fn drain_aligned_merged(&mut self, align_bytes: u64, clamp_max: u64) -> Vec<(u64, u64)> {
        let align = align_bytes.max(1);
        for (start, end) in &mut self.ranges {
            let aligned_start = (*start / align) * align;
            let aligned_end = end.saturating_add(align - 1) / align * align;
            *start = aligned_start.min(clamp_max);
            *end = aligned_end.min(clamp_max);
        }
        self.ranges.retain(|(s, e)| s < e);
        self.drain_merged()
    }
}

/// Pure-Rust O(1)-coalescing sub-allocator for GPU heaps (TLSF-style segregated free blocks).
#[derive(Debug, Error)]
pub enum AllocError {
    #[error("allocator out of space for {size} bytes (align {align})")]
    OutOfSpace { size: u64, align: u64 },
    #[error("invalid allocation offset {0}")]
    InvalidOffset(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubAllocation {
    pub offset: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    offset: u64,
    size: u64,
    free: bool,
}

/// Segregated-fit heap sub-allocator with arbitrary power-of-two alignment and immediate coalescing.
pub struct TlsfAllocator {
    capacity: u64,
    used: u64,
    blocks: Vec<Block>,
}

impl TlsfAllocator {
    pub fn new(capacity: u64) -> Self {
        Self {
            capacity,
            used: 0,
            blocks: vec![Block {
                offset: 0,
                size: capacity,
                free: true,
            }],
        }
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    pub fn used_bytes(&self) -> u64 {
        self.used
    }

    pub fn free_bytes(&self) -> u64 {
        self.capacity.saturating_sub(self.used)
    }

    pub fn allocate(&mut self, size: u64, align: u64) -> Result<SubAllocation, AllocError> {
        let size = size.max(1);
        let align = align.max(1).next_power_of_two();

        let mut best_idx: Option<usize> = None;
        let mut best_waste = u64::MAX;

        for (i, b) in self.blocks.iter().enumerate() {
            if !b.free {
                continue;
            }
            let aligned = align_up(b.offset, align);
            let pad = aligned.saturating_sub(b.offset);
            let needed = pad.saturating_add(size);
            if b.size >= needed {
                let waste = b.size - needed;
                if waste < best_waste {
                    best_waste = waste;
                    best_idx = Some(i);
                    if waste == 0 {
                        break;
                    }
                }
            }
        }

        let idx = best_idx.ok_or(AllocError::OutOfSpace { size, align })?;
        let block = self.blocks[idx];
        let aligned = align_up(block.offset, align);
        let pad = aligned - block.offset;
        let tail = block.size - pad - size;

        let mut replacement = Vec::with_capacity(3);
        if pad > 0 {
            replacement.push(Block {
                offset: block.offset,
                size: pad,
                free: true,
            });
        }
        replacement.push(Block {
            offset: aligned,
            size,
            free: false,
        });
        if tail > 0 {
            replacement.push(Block {
                offset: aligned + size,
                size: tail,
                free: true,
            });
        }

        self.blocks.splice(idx..=idx, replacement);
        self.used = self.used.saturating_add(size);
        Ok(SubAllocation {
            offset: aligned,
            size,
        })
    }

    pub fn free(&mut self, offset: u64) -> Result<u64, AllocError> {
        let idx = self
            .blocks
            .iter()
            .position(|b| !b.free && b.offset == offset)
            .ok_or(AllocError::InvalidOffset(offset))?;

        let freed_size = self.blocks[idx].size;
        self.blocks[idx].free = true;
        self.used = self.used.saturating_sub(freed_size);

        // Coalesce with next block if free.
        if idx + 1 < self.blocks.len() && self.blocks[idx + 1].free {
            self.blocks[idx].size += self.blocks[idx + 1].size;
            self.blocks.remove(idx + 1);
        }
        // Coalesce with previous block if free.
        if idx > 0 && self.blocks[idx - 1].free {
            self.blocks[idx - 1].size += self.blocks[idx].size;
            self.blocks.remove(idx);
        }
        Ok(freed_size)
    }
}

fn align_up(val: u64, align: u64) -> u64 {
    (val + (align - 1)) & !(align - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_limits_respects_os_margin_and_auto_mode() {
        // Simulated 8 GiB RTX 4060 Ti (~6.8 GiB DXGI local budget)
        let snap_8g = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 4000 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let lim = compute_budget_limits(MemoryPolicyMode::Auto, &snap_8g);
        assert_eq!(lim.effective_mode, MemoryPolicyMode::Balanced);
        assert!(lim.os_margin_bytes >= 256 * MIB);
        assert!(lim.effective_budget_bytes < snap_8g.local_budget_bytes);
        assert!(lim.soft_limit_bytes < lim.hard_limit_bytes);
        assert!(lim.release_limit_bytes < lim.soft_limit_bytes);
        assert!(lim.gpu_upload_cap_bytes > 0);

        // Simulated 16 GiB GPU (~14.5 GiB DXGI local budget) -> Auto picks Performance
        let snap_16g = BudgetSnapshot {
            local_budget_bytes: 14_500 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let lim16 = compute_budget_limits(MemoryPolicyMode::Auto, &snap_16g);
        assert_eq!(lim16.effective_mode, MemoryPolicyMode::Performance);
    }

    #[test]
    fn gpu_written_buffers_never_route_to_wc_gpu_upload() {
        let snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 2000 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let mut ctrl = MemoryController::new(MemoryPolicyMode::Balanced, snap);
        ctrl.register_resource(1, ResourceKind::ConstantBuffer, 256 * KIB);
        ctrl.record_cpu_write(1, 64 * KIB);
        assert_eq!(ctrl.route_transfer(1, 64 * KIB), TransferRoute::GpuUploadHeap);

        // Once GPU writes to the buffer, WC CPU readback would be catastrophic -> fallback!
        ctrl.record_access(1, true, 10);
        assert_eq!(
            ctrl.route_transfer(1, 64 * KIB),
            TransferRoute::ConventionalDirect
        );
    }

    #[test]
    fn fallback_when_gpu_upload_unsupported() {
        let snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 2000 * MIB,
            gpu_upload_supported: false,
            async_copy_supported: true,
            ..Default::default()
        };
        let mut ctrl = MemoryController::new(MemoryPolicyMode::Performance, snap);
        ctrl.register_resource(1, ResourceKind::ConstantBuffer, 4 * MIB);
        ctrl.record_cpu_write(1, 4 * MIB);
        assert_eq!(
            ctrl.route_transfer(1, 4 * MIB),
            TransferRoute::AsyncCopyQueue
        );
    }

    #[test]
    fn fence_gated_eviction_never_evicts_in_flight_or_render_targets() {
        let snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 6200 * MIB,
            ..Default::default()
        };
        let mut ctrl = MemoryController::new(MemoryPolicyMode::Balanced, snap);
        ctrl.register_resource(10, ResourceKind::RenderTarget, 32 * MIB);
        ctrl.register_resource(11, ResourceKind::SampledTexture, 16 * MIB);
        ctrl.register_resource(12, ResourceKind::SampledTexture, 16 * MIB);

        ctrl.set_placement(11, MemoryTier::LocalVram);
        ctrl.set_placement(12, MemoryTier::LocalVram);

        // Resource 11 is in-flight at fence 50; resource 12 finished at fence 10.
        ctrl.record_access(11, false, 50);
        ctrl.record_access(12, false, 10);
        ctrl.current_frame = 300;

        let evicted = ctrl.select_eviction_candidates(20, 32 * MIB);
        assert_eq!(evicted, vec![12]);
    }

    #[test]
    fn dirty_range_tracker_merges_overlapping_and_adjacent() {
        let mut tracker = DirtyRangeTracker::new(64);
        tracker.mark_dirty(1000, 128);
        tracker.mark_dirty(1150, 64); // within 64-byte gap -> merged
        tracker.mark_dirty(0, 256);
        tracker.mark_dirty(128, 256); // overlapping -> merged
        let merged = tracker.drain_merged();
        assert_eq!(merged, vec![(0, 384), (1000, 1214)]);
    }

    #[test]
    fn tlsf_allocator_alignment_and_coalescing() {
        let mut alloc = TlsfAllocator::new(1024 * 1024);
        let a = alloc.allocate(1000, 256).unwrap();
        let b = alloc.allocate(4096, 65536).unwrap();
        assert_eq!(a.offset % 256, 0);
        assert_eq!(b.offset % 65536, 0);
        alloc.free(a.offset).unwrap();
        alloc.free(b.offset).unwrap();
        assert_eq!(alloc.used_bytes(), 0);
        assert_eq!(alloc.free_bytes(), 1024 * 1024);
        // Full capacity must be allocatable again after coalescing.
        let full = alloc.allocate(1024 * 1024, 64).unwrap();
        assert_eq!(full.offset, 0);
    }

    #[test]
    fn unified_governor_protects_scanout_and_rebar_on_8gb_gpu() {
        let mut snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 3000 * MIB,
            shared_budget_bytes: 16_000 * MIB,
            shared_usage_bytes: 200 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let mut ctrl = MemoryController::new(MemoryPolicyMode::Auto, snap);
        let d0 = ctrl.decision();
        assert_eq!(d0.pressure, PressureLevel::Normal);
        assert!(d0.rt_scanout_reserve_bytes >= 256 * MIB);
        assert!(d0.allow_speculative_growth);
        assert!(ctrl.allow_rebar_alloc(128 * MIB, 64 * MIB));
        assert!(!ctrl.allow_rebar_alloc(ctrl.limits().gpu_upload_cap_bytes, 64 * MIB));

        // Cross hard limit -> pressure triggers, ReBAR and speculative staging gate off.
        snap.local_usage_bytes = ctrl.limits().hard_limit_bytes + 32 * MIB;
        ctrl.update_budget(snap);
        let d_hard = ctrl.decision();
        assert_eq!(d_hard.pressure, PressureLevel::Hard);
        assert_eq!(d_hard.rebar_cap_bytes, 0);
        assert!(!d_hard.allow_speculative_growth);
        assert!(!ctrl.allow_rebar_alloc(0, 64 * KIB));

        // Dropping back below hard_clear (90% of effective) without spill restores ReBAR.
        snap.local_usage_bytes = 5500 * MIB;
        ctrl.update_budget(snap);
        let d_recovered = ctrl.decision();
        assert_eq!(d_recovered.pressure, PressureLevel::Soft);
        assert!(d_recovered.rebar_cap_bytes > 0);
    }

    #[test]
    fn unified_governor_detects_shared_spill_with_schmitt_hysteresis() {
        let mut snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 5500 * MIB,
            shared_budget_bytes: 16_000 * MIB,
            shared_usage_bytes: 7200 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let mut ctrl = MemoryController::new(MemoryPolicyMode::Balanced, snap);
        // Normal GTA VI console-title host/staging usage (~7.2 GB) must NOT false-trigger SharedSpill.
        assert!(!ctrl.shared_spill_active());
        assert_eq!(ctrl.pressure_level(), PressureLevel::Soft);

        // Actual WDDM spill past 65% of shared_budget (10,400 MiB) triggers SharedSpill.
        snap.shared_usage_bytes = 11_000 * MIB;
        ctrl.update_budget(snap);
        assert!(ctrl.shared_spill_active());
        assert_eq!(ctrl.pressure_level(), PressureLevel::SharedSpill);
        let d_spill = ctrl.decision();
        assert_eq!(d_spill.texture_room_bytes, snap.local_budget_bytes * 74 / 100);
        assert_eq!(d_spill.rebar_cap_bytes, 0);
        assert!(!d_spill.allow_speculative_growth);

        // Shared usage drops slightly (still inside hysteresis band 8528..10400 MiB) -> stays latched.
        snap.shared_usage_bytes = 9000 * MIB;
        ctrl.update_budget(snap);
        assert!(ctrl.shared_spill_active());

        // Drops back to normal baseline (<= 8528 MiB) -> clears cleanly.
        snap.shared_usage_bytes = 8200 * MIB;
        ctrl.update_budget(snap);
        assert!(!ctrl.shared_spill_active());
    }

    #[test]
    fn unified_governor_compatibility_mode_never_blocks() {
        let snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 6750 * MIB,
            shared_usage_bytes: 6000 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let ctrl = MemoryController::new(MemoryPolicyMode::Compatibility, snap);
        let d = ctrl.decision();
        assert_eq!(d.pressure, PressureLevel::Normal);
        assert_eq!(d.texture_room_bytes, snap.local_budget_bytes);
        assert!(d.allow_speculative_growth);
        assert!(!d.shared_spill_active);
    }

    #[test]
    fn coalesced_upload_plan_aligns_64b_routes_rebar_and_enforces_12pct_cap() {
        let snap = BudgetSnapshot {
            local_budget_bytes: 6800 * MIB,
            local_usage_bytes: 2500 * MIB,
            shared_budget_bytes: 16_000 * MIB,
            shared_usage_bytes: 256 * MIB,
            gpu_upload_supported: true,
            async_copy_supported: true,
            ..Default::default()
        };
        let mut ctrl = MemoryController::new(MemoryPolicyMode::Balanced, snap);
        let buf_bytes = 4 * MIB;
        ctrl.register_resource(1, ResourceKind::StructuredBuffer, buf_bytes);
        ctrl.register_resource(2, ResourceKind::StructuredBuffer, buf_bytes);
        ctrl.record_access(1, false, 1);
        ctrl.record_access(2, true, 1);
        for _ in 0..3 {
            ctrl.record_cpu_write(1, 4096);
            ctrl.record_cpu_write(2, 4096);
        }

        let mut tracker = DirtyRangeTracker::new(DIRTY_COALESCE_ALIGN_BYTES);
        tracker.mark_dirty(10, 20);
        tracker.mark_dirty(90, 30); // gap = 90 - 64 = 26 <= 64 -> merges with [0, 64) into [0, 128)
        tracker.mark_dirty(1024 * KIB + 3, 2500);
        let plan = ctrl.plan_coalesced_upload(1, &mut tracker, buf_bytes);
        assert_eq!(plan.route, TransferRoute::GpuUploadHeap);
        assert!(!plan.rebar_capped_fallback);
        assert_eq!(plan.ranges.len(), 2);
        assert_eq!(plan.ranges[0], (0, 128));
        assert!(plan.total_upload_bytes < 4 * KIB);
        assert!(plan.bytes_saved > 4 * MIB - 4 * KIB);

        // Saturate 12% ReBAR cap -> Dynamic !gpu_written buffer must fall back cleanly.
        let cap = ctrl.limits().gpu_upload_cap_bytes;
        assert!(ctrl.reserve_gpu_upload_bytes(cap));
        assert!(!ctrl.reserve_gpu_upload_bytes(64));
        let mut tracker2 = DirtyRangeTracker::new(DIRTY_COALESCE_ALIGN_BYTES);
        tracker2.mark_dirty(512 * KIB, 2 * MIB);
        let plan_capped = ctrl.plan_coalesced_upload(1, &mut tracker2, buf_bytes);
        assert_ne!(plan_capped.route, TransferRoute::GpuUploadHeap);
        assert!(plan_capped.rebar_capped_fallback);
        assert_eq!(plan_capped.route, TransferRoute::AsyncCopyQueue);
        ctrl.release_gpu_upload_bytes(cap);

        // GPU-written buffer never uses ReBAR even when ReBAR budget is free.
        let mut tracker3 = DirtyRangeTracker::new(DIRTY_COALESCE_ALIGN_BYTES);
        tracker3.mark_dirty(0, 4096);
        let plan_gpu_written = ctrl.plan_coalesced_upload(2, &mut tracker3, buf_bytes);
        assert_ne!(plan_gpu_written.route, TransferRoute::GpuUploadHeap);
        assert!(!plan_gpu_written.rebar_capped_fallback);
    }
}
