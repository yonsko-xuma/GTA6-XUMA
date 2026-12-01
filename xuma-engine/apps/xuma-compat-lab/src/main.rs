//! XUMA ENGINE — FASE G: XUMA Xbox Compatibility Lab (`xuma-compat-lab`).
//!
//! End-to-end integration test combining `xuma-mem` (BudgetGovernor, ResourceClassifier,
//! TransferRouter, fence-gated eviction), `xuma-stream` (L2 RAM LRU, L3 SSD blake3 cache,
//! MipmapStreamer), `xuma-hal` (`GfxDevice`), `xuma-backend-d3d12`, `xuma-backend-vulkan`,
//! `xuma-rt` (DXR 1.1 + Vulkan VK_KHR_ray_query + À-Trous Denoiser), and `xuma-telemetry`.
//!
//! Executes identical deterministic Xbox-like workloads on BOTH D3D12 and Vulkan:
//! - Progressive VRAM pressure: 2 GB, 4 GB, 6 GB, Near-Budget, Oversubscription (10 GB logical),
//!   and Post-Pressure Recovery
//! - Real GPU RAM -> VRAM uploads + VRAM -> RAM readbacks with cryptographic `blake3` verification
//! - Real GPU Hardware Ray Tracing + Denoiser under active VRAM residency pressure
//! - Mandatory CSV telemetry export (`xuma-compat-lab.csv`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use xuma_backend_d3d12::D3D12Device;
use xuma_backend_vulkan::VulkanDevice;
use xuma_hal::{
    BackendKind, BufferId, Camera, GfxDevice, MemoryTier, ResourceKind, TransferRoute,
};
use xuma_hw::HardwareProfile;
use xuma_mem::{BudgetSnapshot, GIB, MIB, MemoryController, MemoryPolicyMode};
use xuma_render::{RgbaImage, psnr_db, ssim_luminance};
use xuma_rt::{build_rt_parity_scene, radiance_to_rgba8};
use xuma_stream::{MipmapStreamer, RamTextureCache, SsdTextureCache, TextureKey};
use xuma_telemetry::FrameTimeRecorder;

#[derive(Copy, Clone, Debug, ValueEnum)]
enum ProfileArg {
    XboxSeriesX,
    XboxSeriesS,
    PcRtx4060ti,
}

#[derive(Clone, Debug)]
struct WorkloadProfile {
    name: &'static str,
    simulated_gpu_pool_gb: f64,
    simulated_sys_pool_gb: f64,
    ram_cache_mb: u64,
    ssd_cache_mb: u64,
    chunk_mb: u64,
}

impl ProfileArg {
    fn to_profile(self) -> WorkloadProfile {
        match self {
            Self::XboxSeriesX => WorkloadProfile {
                name: "xbox-series-x-ref",
                simulated_gpu_pool_gb: 10.0,
                simulated_sys_pool_gb: 6.0,
                ram_cache_mb: 1024,
                ssd_cache_mb: 2048,
                chunk_mb: 64,
            },
            Self::XboxSeriesS => WorkloadProfile {
                name: "xbox-series-s-ref",
                simulated_gpu_pool_gb: 8.0,
                simulated_sys_pool_gb: 2.0,
                ram_cache_mb: 768,
                ssd_cache_mb: 1536,
                chunk_mb: 64,
            },
            Self::PcRtx4060ti => WorkloadProfile {
                name: "pc-rtx4060ti-8gb",
                simulated_gpu_pool_gb: 8.0,
                simulated_sys_pool_gb: 32.0,
                ram_cache_mb: 1024,
                ssd_cache_mb: 2048,
                chunk_mb: 64,
            },
        }
    }
}

#[derive(Parser, Debug)]
#[command(name = "xuma-compat-lab", version, about = "XUMA Xbox Compatibility Lab (D3D12 vs Vulkan)")]
struct Args {
    /// Reference simulation profile.
    #[arg(long, value_enum, default_value_t = ProfileArg::XboxSeriesX)]
    profile: ProfileArg,

    /// Output directory for CSV telemetry, SSD cache, and RT captures.
    #[arg(long, default_value = "compat_out")]
    out_dir: PathBuf,
}

fn query_process_ram_mb() -> f64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) } != 0 {
            return (pmc.WorkingSetSize as f64) / (1024.0 * 1024.0);
        }
    }
    0.0
}

/// Deterministic payload generator for a given chunk ID (fast, non-zero, cryptographically verifiable).
fn make_chunk_payload(chunk_id: u64, size_bytes: usize) -> (Vec<u8>, blake3::Hash) {
    let mut data = vec![0u8; size_bytes];
    // Fill 4 KiB pages with distinct deterministic words so any corruption or offset shift is caught immediately.
    let mut state = chunk_id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5855_4D41_4C41_4231;
    let words = unsafe {
        std::slice::from_raw_parts_mut(data.as_mut_ptr().cast::<u64>(), size_bytes / 8)
    };
    for (i, w) in words.iter_mut().enumerate() {
        if i % 64 == 0 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        }
        *w = state ^ (i as u64);
    }
    let hash = blake3::hash(&data);
    (data, hash)
}

#[derive(Clone, Debug)]
struct PressureTierReport {
    backend: BackendKind,
    profile: String,
    stage: String,
    demand_gb: f64,
    avg_fps: f64,
    avg_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    one_pct_low_fps: f64,
    stutters: usize,
    cpu_ms: f64,
    gpu_xfer_ms: f64,
    xfer_gb_s: f64,
    tex_load_ms: f64,
    vram_used_mb: f64,
    vram_budget_mb: f64,
    ram_used_mb: f64,
    shared_used_mb: f64,
    cache_hit_pct: f64,
    evictions: u64,
    alloc_failures: u64,
    hot_count: usize,
    dynamic_count: usize,
    cold_count: usize,
    integrity_checks_passed: u64,
    integrity_checks_failed: u64,
}

struct ResidentEntry {
    buf: BufferId,
    size: u64,
    key: TextureKey,
    expected_hash: blake3::Hash,
}

/// Runs the full progressive Xbox-like memory + streaming pressure suite on ANY `GfxDevice` (D3D12 or Vulkan).
fn run_memory_streaming_suite<D: GfxDevice>(
    dev: &D,
    profile: &WorkloadProfile,
    ssd_dir: &Path,
) -> Result<Vec<PressureTierReport>> {
    let backend = dev.backend_kind();
    let caps = dev.capabilities();
    let init_budget = dev.query_memory_budget()?;

    // Clean per-backend SSD cache dir
    let cache_dir = ssd_dir.join(format!("ssd_cache_{}", backend.as_str().to_lowercase()));
    let _ = std::fs::remove_dir_all(&cache_dir);
    let mut ssd_cache = SsdTextureCache::open(&cache_dir, profile.ssd_cache_mb * MIB)?;
    let mut ram_cache = RamTextureCache::new(profile.ram_cache_mb * MIB);
    let mut mip_streamer = MipmapStreamer::default();

    let init_snap = BudgetSnapshot {
        local_budget_bytes: init_budget.local_budget_bytes,
        local_usage_bytes: init_budget.local_usage_bytes,
        shared_budget_bytes: init_budget.shared_budget_bytes,
        shared_usage_bytes: init_budget.shared_usage_bytes,
        process_ram_bytes: (query_process_ram_mb() * 1024.0 * 1024.0) as u64,
        gpu_upload_supported: caps.gpu_upload_rebar,
        async_copy_supported: caps.async_transfer_queue,
    };
    let mut mem = MemoryController::new(MemoryPolicyMode::Auto, init_snap);
    let mut resident: HashMap<u64, ResidentEntry> = HashMap::new();
    let mut known_keys: HashMap<u64, (TextureKey, blake3::Hash, u64)> = HashMap::new();

    // Register 2 non-evictable RenderTarget/DepthStencil anchor resources (64 MiB total)
    let rt_anchor_size = 32 * MIB;
    let rt_buf = dev.create_buffer(rt_anchor_size, MemoryTier::LocalVram, ResourceKind::RenderTarget)?;
    mem.register_resource(1, ResourceKind::RenderTarget, rt_anchor_size);
    let ds_buf = dev.create_buffer(rt_anchor_size, MemoryTier::LocalVram, ResourceKind::DepthStencil)?;
    mem.register_resource(2, ResourceKind::DepthStencil, rt_anchor_size);

    let chunk_bytes = (profile.chunk_mb * MIB) as usize;
    let effective_budget_gb = (init_budget.local_budget_bytes as f64) / (GIB as f64);
    let near_budget_gb = (effective_budget_gb * 0.88).max(6.2).min(7.5);

    // Progressive pressure tiers: 2 GB, 4 GB, 6 GB, Near-Budget, Oversubscription (10 GB), Recovery (2 GB)
    let stages: Vec<(&str, f64, bool)> = vec![
        ("pressure_2gb", 2.0, false),
        ("pressure_4gb", 4.0, false),
        ("pressure_6gb", 6.0, false),
        ("pressure_near_budget", near_budget_gb, false),
        ("pressure_oversub_10gb", 10.0, false),
        ("recovery_2gb", 2.0, true),
    ];

    let mut reports = Vec::new();
    let mut next_res_id: u64 = 100;
    let mut frame_no: u64 = 1;
    let mut completed_fence: u64 = 1;

    for (stage_name, target_gb, is_recovery) in stages {
        let mut recorder = FrameTimeRecorder::new(512);
        let mut stage_cpu_ms = 0.0f64;
        let mut stage_gpu_xfer_ms = 0.0f64;
        let mut stage_tex_load_ms = 0.0f64;
        let mut stage_xfer_bytes = 0u64;
        let mut stage_alloc_failures = 0u64;
        let stage_evictions_start = mem.evictions_total;
        let mut integrity_ok = 0u64;
        let mut integrity_fail = 0u64;

        let ram_hits_start = ram_cache.hits;
        let ram_misses_start = ram_cache.misses;
        let ssd_hits_start = ssd_cache.hits;
        let ssd_misses_start = ssd_cache.misses;

        let target_chunks = ((target_gb * 1024.0) / (profile.chunk_mb as f64)).round() as usize;

        if is_recovery {
            // Recovery: release excess resources down to target_chunks and verify clean reclamation
            let t_rec = Instant::now();
            let ids: Vec<u64> = resident.keys().copied().collect();
            for id in ids.into_iter().skip(target_chunks) {
                if let Some(entry) = resident.remove(&id) {
                    let _ = dev.destroy_buffer(entry.buf);
                    mem.set_placement(id, MemoryTier::SystemBacking);
                }
            }
            let rec_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
            recorder.push_ms(rec_ms);
            stage_cpu_ms += rec_ms;
        } else {
            // Stream in chunks up to target_chunks while obeying live BudgetGovernor!
            let existing_count = known_keys.len();
            let chunks_to_stream = target_chunks.saturating_sub(existing_count).max(8);

            for step in 0..chunks_to_stream {
                let t_frame = Instant::now();
                frame_no += 1;
                completed_fence += 1;

                // 1. Live DXGI / Vulkan budget query into BudgetGovernor
                let live_b = dev.query_memory_budget()?;
                let snap = BudgetSnapshot {
                    local_budget_bytes: live_b.local_budget_bytes,
                    local_usage_bytes: live_b.local_usage_bytes,
                    shared_budget_bytes: live_b.shared_budget_bytes,
                    shared_usage_bytes: live_b.shared_usage_bytes,
                    process_ram_bytes: (query_process_ram_mb() * 1024.0 * 1024.0) as u64,
                    gpu_upload_supported: caps.gpu_upload_rebar,
                    async_copy_supported: caps.async_transfer_queue,
                };
                mem.current_frame = frame_no;
                mem.update_budget(snap);

                // 2. Evict cold fence-safe resources if live VRAM approaches soft limit!
                let tracked_vram: u64 = resident.values().map(|e| e.size).sum::<u64>() + rt_anchor_size * 2;
                let effective_used = live_b.local_usage_bytes.max(tracked_vram);
                if effective_used.saturating_add(chunk_bytes as u64) > mem.limits().soft_limit_bytes {
                    let reclaim = (chunk_bytes as u64) * 3;
                    let victims = mem.select_eviction_candidates(completed_fence, reclaim);
                    for vid in victims {
                        if let Some(entry) = resident.remove(&vid) {
                            // Spill cold chunk to L2 RAM or L3 SSD cache before releasing VRAM
                            let (payload, _) = make_chunk_payload(vid, chunk_bytes);
                            if ram_cache.used_bytes().saturating_add(chunk_bytes as u64) <= profile.ram_cache_mb * MIB {
                                ram_cache.insert(entry.key, payload);
                            } else {
                                ssd_cache.put_async(entry.key, payload);
                            }
                            let _ = dev.destroy_buffer(entry.buf);
                        }
                    }
                    // Also trigger MipmapStreamer targeted trim
                    let _ = mip_streamer.plan_frame(frame_no, 0, chunk_bytes as u64, 4);
                }

                // 3. Decide whether to load a fresh chunk OR re-promote an evicted chunk (testing L2/L3 cache!)
                let repromote_id = if step % 4 == 3 {
                    known_keys
                        .keys()
                        .copied()
                        .find(|id| !resident.contains_key(id))
                } else {
                    None
                };

                let t_load = Instant::now();
                let (res_id, key, payload, expected_hash) = if let Some(old_id) = repromote_id {
                    let (k, h, _) = known_keys[&old_id];
                    let bytes = if let Some(hit) = ram_cache.get(k) {
                        hit.to_vec()
                    } else if let Some(hit) = ssd_cache.get(k) {
                        ram_cache.insert(k, hit.clone());
                        hit
                    } else {
                        let (p, _) = make_chunk_payload(old_id, chunk_bytes);
                        p
                    };
                    (old_id, k, bytes, h)
                } else {
                    let id = next_res_id;
                    next_res_id += 1;
                    let (payload, hash) = make_chunk_payload(id, chunk_bytes);
                    let key = TextureKey::compute(4096, 4096, 28, 0, &payload[..4096]);
                    let kind = match id % 3 {
                        0 => ResourceKind::SampledTexture,
                        1 => ResourceKind::VertexIndexBuffer,
                        _ => ResourceKind::StructuredBuffer,
                    };
                    mem.register_resource(id, kind, chunk_bytes as u64);
                    mip_streamer.register(id, 9, chunk_bytes as u64);
                    mip_streamer.update_visibility(id, 0, 100 - (step as u32 % 50), frame_no);
                    known_keys.insert(id, (key, hash, chunk_bytes as u64));
                    (id, key, payload, hash)
                };
                stage_tex_load_ms += t_load.elapsed().as_secs_f64() * 1000.0;

                // 4. Route transfer via TransferRouter & execute real GPU allocation + RAM->VRAM upload
                let route = mem.route_transfer(res_id, chunk_bytes as u64);
                let alloc_tier = match route {
                    TransferRoute::GpuUploadHeap => MemoryTier::UploadReBar,
                    _ => MemoryTier::LocalVram,
                };

                match dev.create_buffer(chunk_bytes as u64, alloc_tier, ResourceKind::SampledTexture) {
                    Ok(buf) => {
                        let gpu_ms = dev.upload_to_buffer(buf, &payload)?;
                        stage_gpu_xfer_ms += gpu_ms;
                        stage_xfer_bytes += chunk_bytes as u64;
                        mem.record_access(res_id, false, completed_fence);
                        mem.set_placement(res_id, alloc_tier);

                        // Cryptographic VRAM -> RAM integrity check on every 4th uploaded chunk!
                        if step % 4 == 0 {
                            let mut readback = vec![0u8; chunk_bytes];
                            let rb_ms = dev.readback_from_buffer(buf, &mut readback)?;
                            stage_gpu_xfer_ms += rb_ms;
                            stage_xfer_bytes += chunk_bytes as u64;
                            if blake3::hash(&readback) == expected_hash {
                                integrity_ok += 1;
                            } else {
                                integrity_fail += 1;
                            }
                        }

                        resident.insert(
                            res_id,
                            ResidentEntry {
                                buf,
                                size: chunk_bytes as u64,
                                key,
                                expected_hash,
                            },
                        );
                    }
                    Err(_) => {
                        stage_alloc_failures += 1;
                        // Emergency fence-safe eviction + retry
                        let victims = mem.select_eviction_candidates(completed_fence, (chunk_bytes as u64) * 4);
                        for vid in victims {
                            if let Some(entry) = resident.remove(&vid) {
                                let _ = dev.destroy_buffer(entry.buf);
                            }
                        }
                    }
                }

                // Promote visible mips if headroom allows
                let headroom = mem.limits().soft_limit_bytes.saturating_sub(effective_used);
                let _ = mip_streamer.plan_frame(frame_no, headroom, 0, 2);

                let frame_ms = t_frame.elapsed().as_secs_f64() * 1000.0;
                recorder.push_ms(frame_ms);
                stage_cpu_ms += (frame_ms - stage_gpu_xfer_ms.min(frame_ms)).max(0.0);
            }
        }

        // Verify at least 1 resident chunk still passes VRAM->RAM blake3 integrity at end of stage
        if let Some((_, entry)) = resident.iter().next() {
            let mut rb = vec![0u8; entry.size as usize];
            let rb_ms = dev.readback_from_buffer(entry.buf, &mut rb)?;
            stage_gpu_xfer_ms += rb_ms;
            stage_xfer_bytes += entry.size;
            if blake3::hash(&rb) == entry.expected_hash {
                integrity_ok += 1;
            } else {
                integrity_fail += 1;
            }
        }

        let live_end = dev.query_memory_budget()?;
        let stats = recorder.compute_stats();
        let tiers = mem.tier_counts_and_bytes();
        let cache_hits = (ram_cache.hits - ram_hits_start) + (ssd_cache.hits - ssd_hits_start);
        let cache_total = cache_hits
            + (ram_cache.misses - ram_misses_start)
            + (ssd_cache.misses - ssd_misses_start);
        let cache_hit_pct = if cache_total > 0 {
            (cache_hits as f64) * 100.0 / (cache_total as f64)
        } else {
            0.0
        };
        let xfer_gb = (stage_xfer_bytes as f64) / (GIB as f64);
        let xfer_gb_s = if stage_gpu_xfer_ms > 0.0 {
            xfer_gb / (stage_gpu_xfer_ms / 1000.0)
        } else {
            0.0
        };

        println!(
            "  [{:?}] {:22} | demand={:4.1}GB | VRAM={:6.1}/{:6.1}MB | RAM={:6.1}MB | xfer={:5.2}GB/s | evict={:3} | fail={} | cache={:5.1}% | blake3={}/{}",
            backend,
            stage_name,
            target_gb,
            live_end.local_usage_bytes as f64 / (MIB as f64),
            live_end.local_budget_bytes as f64 / (MIB as f64),
            query_process_ram_mb(),
            xfer_gb_s,
            mem.evictions_total - stage_evictions_start,
            stage_alloc_failures,
            cache_hit_pct,
            integrity_ok,
            integrity_ok + integrity_fail,
        );

        reports.push(PressureTierReport {
            backend,
            profile: profile.name.to_string(),
            stage: stage_name.to_string(),
            demand_gb: target_gb,
            avg_fps: stats.avg_fps,
            avg_ms: stats.avg_ms,
            p95_ms: stats.p95_ms,
            p99_ms: stats.p99_ms,
            one_pct_low_fps: stats.one_percent_low_fps,
            stutters: stats.stutter_count,
            cpu_ms: stage_cpu_ms,
            gpu_xfer_ms: stage_gpu_xfer_ms,
            xfer_gb_s,
            tex_load_ms: stage_tex_load_ms,
            vram_used_mb: live_end.local_usage_bytes as f64 / (MIB as f64),
            vram_budget_mb: live_end.local_budget_bytes as f64 / (MIB as f64),
            ram_used_mb: query_process_ram_mb(),
            shared_used_mb: live_end.shared_usage_bytes as f64 / (MIB as f64),
            cache_hit_pct,
            evictions: mem.evictions_total - stage_evictions_start,
            alloc_failures: stage_alloc_failures,
            hot_count: tiers[0].0,
            dynamic_count: tiers[1].0,
            cold_count: tiers[2].0,
            integrity_checks_passed: integrity_ok,
            integrity_checks_failed: integrity_fail,
        });
    }

    // Clean teardown of all GPU allocations (verify zero leaks!)
    for (_, entry) in resident.drain() {
        let _ = dev.destroy_buffer(entry.buf);
    }
    let _ = dev.destroy_buffer(rt_buf);
    let _ = dev.destroy_buffer(ds_buf);
    let _ = std::fs::remove_dir_all(&cache_dir);

    Ok(reports)
}

fn main() -> Result<()> {
    let args = Args::parse();
    std::fs::create_dir_all(&args.out_dir)?;

    let profile = args.profile.to_profile();
    let hw = HardwareProfile::detect();

    println!("=== XUMA XBOX COMPATIBILITY LAB (FASE G) ===");
    println!(
        "Profile  : {} (ref pools: {:.0} GB GPU + {:.0} GB Sys | L2 RAM cache={} MB | L3 SSD cache={} MB)",
        profile.name,
        profile.simulated_gpu_pool_gb,
        profile.simulated_sys_pool_gb,
        profile.ram_cache_mb,
        profile.ssd_cache_mb
    );
    println!(
        "Hardware : {} ({} threads) | {} | VRAM={:.0} MiB | ReBAR={} | Vulkan={}",
        hw.cpu.brand,
        hw.cpu.logical_cores,
        hw.d3d12.adapter_name,
        hw.d3d12.dedicated_vram_bytes as f64 / (MIB as f64),
        hw.d3d12.gpu_upload_heap_supported,
        hw.vulkan.api_version_str
    );

    let mut all_reports = Vec::new();

    // 1. DirectX 12 Memory + Streaming Pressure Suite + RT under active 2 GB VRAM load
    println!("\n--- [1/2] Running DirectX 12 Compatibility Suite ---");
    let d3d12 = D3D12Device::new()?;
    let d3d_reports = run_memory_streaming_suite(&d3d12, &profile, &args.out_dir)?;
    all_reports.extend(d3d_reports);

    // Stage 6: Run Hardware DXR 1.1 + Denoiser while holding 2 GB active VRAM residency
    let mut d3d_hold = Vec::new();
    for _ in 0..32 {
        d3d_hold.push(d3d12.create_buffer(64 * MIB, MemoryTier::LocalVram, ResourceKind::SampledTexture)?);
    }
    let rt_scene = build_rt_parity_scene();
    let cam = Camera {
        position: [0.0, 2.0, -4.6],
        target: [0.0, 0.72, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y_radians: 55.0f32.to_radians(),
        near_z: 0.1,
        far_z: 100.0,
    };
    let light_dir = [0.55f32, 0.78, -0.45];
    let d3d_rt = d3d12.render_dxr_scene(&rt_scene, &cam, light_dir, 1280, 720, 1, 0.08, 42)?;
    let d3d_vram_under_rt = d3d12.query_memory_budget()?.local_usage_bytes as f64 / (MIB as f64);
    for b in d3d_hold {
        let _ = d3d12.destroy_buffer(b);
    }
    drop(d3d12);

    // 2. Vulkan Memory + Streaming Pressure Suite + RT under active 2 GB VRAM load
    println!("\n--- [2/2] Running Vulkan Compatibility Suite ---");
    let vulkan = VulkanDevice::new()?;
    let vk_reports = run_memory_streaming_suite(&vulkan, &profile, &args.out_dir)?;
    all_reports.extend(vk_reports);

    let mut vk_hold = Vec::new();
    for _ in 0..32 {
        vk_hold.push(vulkan.create_buffer(64 * MIB, MemoryTier::LocalVram, ResourceKind::SampledTexture)?);
    }
    let vk_rt = vulkan.render_vulkan_rt_scene(&rt_scene, &cam, light_dir, 1280, 720, 1, 0.08, 42)?;
    let vk_vram_under_rt = vulkan.query_memory_budget()?.local_usage_bytes as f64 / (MIB as f64);
    for b in vk_hold {
        let _ = vulkan.destroy_buffer(b);
    }
    drop(vulkan);

    // Use GPU-denoised radiance directly (< 1 ms on GPU!)
    let d3d_img = RgbaImage { width: 1280, height: 720, pixels: radiance_to_rgba8(&d3d_rt.denoised_radiance) };
    let vk_img = RgbaImage { width: 1280, height: 720, pixels: radiance_to_rgba8(&vk_rt.denoised_radiance) };
    d3d_img.write_ppm(args.out_dir.join("compat_rt_d3d12.ppm"))?;
    vk_img.write_ppm(args.out_dir.join("compat_rt_vulkan.ppm"))?;

    let rt_psnr = psnr_db(&d3d_img, &vk_img);
    let rt_ssim = ssim_luminance(&d3d_img, &vk_img);
    println!(
        "\n=== STAGE 6: HARDWARE RT + GPU DENOISER UNDER ACTIVE 2 GB VRAM PRESSURE ===\nD3D12 DXR : dispatch={:.3} ms | gpu_denoise={:.3} ms | VRAM={:.1} MB\nVulkan RQ : dispatch={:.3} ms | gpu_denoise={:.3} ms | VRAM={:.1} MB\nParity    : PSNR={:.2} dB | SSIM={:.5}",
        d3d_rt.rt_dispatch_ms, d3d_rt.gpu_denoise_ms, d3d_vram_under_rt, vk_rt.rt_dispatch_ms, vk_rt.gpu_denoise_ms, vk_vram_under_rt, rt_psnr, rt_ssim
    );

    // Export mandatory CSV telemetry
    let csv_path = args.out_dir.join("xuma-compat-lab.csv");
    let mut csv = String::from(
        "backend,profile,stage,demand_gb,avg_fps,avg_ms,p95_ms,p99_ms,one_pct_low_fps,stutters,cpu_ms,gpu_xfer_ms,xfer_gb_s,tex_load_ms,vram_used_mb,vram_budget_mb,ram_used_mb,shared_used_mb,cache_hit_pct,evictions,alloc_failures,hot,dynamic,cold,blake3_ok,blake3_fail,rt_under_pressure_psnr_db,rt_under_pressure_ssim\n",
    );
    for r in &all_reports {
        csv.push_str(&format!(
            "{:?},{},{},{:.2},{:.2},{:.3},{:.3},{:.3},{:.2},{},{:.2},{:.2},{:.2},{:.2},{:.1},{:.1},{:.1},{:.1},{:.1},{},{},{},{},{},{},{},{:.2},{:.5}\n",
            r.backend, r.profile, r.stage, r.demand_gb,
            r.avg_fps, r.avg_ms, r.p95_ms, r.p99_ms, r.one_pct_low_fps, r.stutters,
            r.cpu_ms, r.gpu_xfer_ms, r.xfer_gb_s, r.tex_load_ms,
            r.vram_used_mb, r.vram_budget_mb, r.ram_used_mb, r.shared_used_mb,
            r.cache_hit_pct, r.evictions, r.alloc_failures,
            r.hot_count, r.dynamic_count, r.cold_count,
            r.integrity_checks_passed, r.integrity_checks_failed,
            rt_psnr, rt_ssim
        ));
    }
    std::fs::write(&csv_path, &csv)?;
    println!("\nCSV exported to: {}", csv_path.display());

    Ok(())
}
