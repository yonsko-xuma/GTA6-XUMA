use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use clap::{Parser, Subcommand};
use xuma_backend_d3d12::D3D12Device;
use xuma_backend_vulkan::VulkanDevice;
use xuma_core::{
    AutoBackendSelector, BenchmarkCache, ENGINE_VERSION, SelectionConstraints, XumaEngine,
};
use xuma_hal::{BackendKind, BackendPreference, GfxDevice, MemoryTier, ResourceKind, TransferRoute};
use xuma_hw::HardwareProfile;
use xuma_mem::{KIB, MIB, MemoryPolicyMode};
use xuma_telemetry::{BackendBenchmarkEntry, UmaTelemetrySnapshot};

#[derive(Parser)]
#[command(name = "xuma-cli", version, about = "XUMA Independent Graphics Engine CLI")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Detect real CPU, RAM, DirectX 12, Vulkan, and ReBAR capabilities and run Auto Backend Selector.
    Probe {
        /// Backend preference: auto, d3d12, vulkan, custom
        #[arg(long, default_value = "auto")]
        backend: String,
    },
    /// Run a live memory-intelligence self-test against this machine's real DXGI VRAM budget.
    Selftest,
    /// Run an identical A/B transfer benchmark on D3D12 vs Vulkan and save to xuma-bench-cache.toml.
    Bench {
        /// Measured iterations per route
        #[arg(long, default_value_t = 64)]
        iterations: usize,
        /// Payload size in MiB per transfer
        #[arg(long, default_value_t = 8)]
        payload_mb: u64,
        /// Optional path to write xuma-bench-cache.toml
        #[arg(long)]
        cache_path: Option<PathBuf>,
    },
    /// Compare CPU Morton 8x8 detiling vs Vulkan 1.3 SPIR-V GPU Compute detiling (byte-for-byte verified).
    BenchDetile {
        #[arg(long, default_value_t = 2048)]
        width: u32,
        #[arg(long, default_value_t = 2048)]
        height: u32,
        #[arg(long, default_value_t = 32)]
        iterations: usize,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Command::Probe { backend } => {
            let pref = BackendPreference::parse(&backend);
            let engine = XumaEngine::bootstrap(
                pref,
                MemoryPolicyMode::Auto,
                &BenchmarkCache::default(),
                SelectionConstraints {
                    require_d3d12_streamline: false,
                    vulkan_backend_ready: false,
                },
            )?;

            println!("=== XUMA HARDWARE PROFILE ===");
            println!(
                "CPU       : {} ({} logical cores)",
                engine.profile.cpu.brand, engine.profile.cpu.logical_cores
            );
            println!(
                "RAM       : {:.2} GiB total ({:.2} GiB available)",
                engine.profile.memory.total_phys_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                engine.profile.memory.avail_phys_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            );
            println!(
                "D3D12     : available={} | {} | VRAM={} MiB | Budget={} MiB (Used={} MiB) | ReBAR(GPU_UPLOAD)={} | TiledTier={} | DXR={} | Mesh={}",
                engine.profile.d3d12.available,
                engine.profile.d3d12.adapter_name,
                engine.profile.d3d12.dedicated_vram_bytes / MIB,
                engine.profile.d3d12.local_budget_bytes / MIB,
                engine.profile.d3d12.local_usage_bytes / MIB,
                engine.profile.d3d12.gpu_upload_heap_supported,
                engine.profile.d3d12.tiled_resources_tier,
                engine.profile.d3d12.raytracing_tier,
                engine.profile.d3d12.mesh_shader_tier,
            );
            println!(
                "VULKAN    : available={} | {} | API={} | VRAM={} MiB | ReBAR_Heap={} MiB | Queues(gfx={} cmp={} dma={}) | mem_budget={} timeline={} dyn_render={} desc_buf={} gpl={} sparse2d={}",
                engine.profile.vulkan.available,
                engine.profile.vulkan.device_name,
                engine.profile.vulkan.api_version_str,
                engine.profile.vulkan.dedicated_vram_bytes / MIB,
                engine.profile.vulkan.rebar_heap_bytes / MIB,
                engine.profile.vulkan.graphics_queues,
                engine.profile.vulkan.async_compute_queues,
                engine.profile.vulkan.dedicated_transfer_queues,
                engine.profile.vulkan.ext_memory_budget,
                engine.profile.vulkan.ext_timeline_semaphore,
                engine.profile.vulkan.ext_dynamic_rendering,
                engine.profile.vulkan.ext_descriptor_buffer,
                engine.profile.vulkan.ext_graphics_pipeline_library,
                engine.profile.vulkan.sparse_residency_image_2d,
            );
            println!(
                "VULKAN RT : accel_struct={} rt_pipeline={} ray_query={} deferred_host={} bda={}",
                engine.profile.vulkan.ext_acceleration_structure,
                engine.profile.vulkan.ext_ray_tracing_pipeline,
                engine.profile.vulkan.ext_ray_query,
                engine.profile.vulkan.ext_deferred_host_operations,
                engine.profile.vulkan.ext_buffer_device_address,
            );
            println!(
                "AUTO      : selected={} | reason={}",
                engine.decision.selected.as_str(),
                engine.decision.reason
            );
            let lim = engine.memory.limits();
            println!(
                "MEM POLICY: mode={} | OS_Margin={} MiB | Effective={} MiB | Soft={} MiB | Hard={} MiB | Release={} MiB | ReBAR_Cap={} MiB",
                lim.effective_mode.as_str(),
                lim.os_margin_bytes / MIB,
                lim.effective_budget_bytes / MIB,
                lim.soft_limit_bytes / MIB,
                lim.hard_limit_bytes / MIB,
                lim.release_limit_bytes / MIB,
                lim.gpu_upload_cap_bytes / MIB,
            );
        }
        Command::Selftest => {
            let mut engine = XumaEngine::bootstrap(
                BackendPreference::Auto,
                MemoryPolicyMode::Auto,
                &BenchmarkCache::default(),
                SelectionConstraints::default(),
            )?;

            engine
                .memory
                .register_resource(1, ResourceKind::RenderTarget, 32 * MIB);
            engine
                .memory
                .register_resource(2, ResourceKind::ConstantBuffer, 512 * KIB);
            engine
                .memory
                .register_resource(3, ResourceKind::SampledTexture, 64 * MIB);
            engine.memory.set_placement(3, MemoryTier::LocalVram);

            engine.memory.record_cpu_write(2, 256 * KIB);
            let route = engine.memory.route_transfer(2, 256 * KIB);

            engine.memory.current_frame = 200;
            let evicted = engine.memory.select_eviction_candidates(100, 64 * MIB);
            let tiers = engine.memory.tier_counts_and_bytes();

            let snap = UmaTelemetrySnapshot {
                backend: engine.decision.selected.as_str().to_string(),
                mode: engine.memory.limits().effective_mode.as_str().to_string(),
                vram_used_mb: engine.profile.d3d12.local_usage_bytes / MIB,
                vram_budget_mb: engine.profile.d3d12.local_budget_bytes / MIB,
                hot_count: tiers[0].0,
                hot_mb: tiers[0].1 / MIB,
                dynamic_count: tiers[1].0,
                dynamic_mb: tiers[1].1 / MIB,
                cold_count: tiers[2].0,
                cold_mb: tiers[2].1 / MIB,
                evictions: evicted.len() as u64,
                ..Default::default()
            };
            println!("Dynamic CB route : {route:?}");
            println!("Evicted cold IDs : {evicted:?}");
            println!("{}", snap.format_log_line());
        }
        Command::Bench {
            iterations,
            payload_mb,
            cache_path,
        } => {
            let payload_bytes = payload_mb.max(1) * MIB;
            let profile = HardwareProfile::detect();
            let routes = [
                TransferRoute::ConventionalDirect,
                TransferRoute::AsyncCopyQueue,
                TransferRoute::GpuUploadHeap,
            ];

            println!(
                "=== XUMA A/B TRANSFER BENCHMARK ({iterations} iters x {payload_mb} MiB) ==="
            );
            println!(
                "{:<8} {:<20} {:>10} {:>10} {:>10} {:>10}",
                "BACKEND", "ROUTE", "CPU_MS", "AVG_MS", "P99_MS", "GB/S"
            );

            let mut cache = BenchmarkCache::default();

            let d3d = D3D12Device::new()?;
            let d3d_budget = d3d.query_memory_budget()?;
            let mut d3d_copy_res = None;
            for &route in &routes {
                let r = d3d.bench_transfer(iterations, payload_bytes, route)?;
                println!(
                    "{:<8} {:<20} {:>10.3} {:>10.3} {:>10.3} {:>10.2}",
                    "D3D12",
                    format!("{route:?}"),
                    r.avg_cpu_submit_ms,
                    r.avg_total_ms,
                    r.frame_stats.p99_ms,
                    r.throughput_gb_s
                );
                if route == TransferRoute::AsyncCopyQueue {
                    d3d_copy_res = Some(r);
                }
            }
            if let Some(r) = d3d_copy_res {
                cache.entries.push(BackendBenchmarkEntry {
                    backend: BackendKind::D3D12,
                    gpu_name: profile.d3d12.adapter_name.clone(),
                    driver_version: "d3d12".to_string(),
                    engine_version: ENGINE_VERSION.to_string(),
                    cpu_submit_ms: r.avg_cpu_submit_ms,
                    gpu_exec_ms: r.avg_total_ms,
                    upload_ms: r.avg_total_ms,
                    detile_ms: 0.0,
                    peak_vram_mb: d3d_budget.local_usage_bytes / MIB,
                    peak_ram_mb: 0,
                    frame_stats: r.frame_stats,
                });
            }

            let vk = VulkanDevice::new()?;
            let vk_budget = vk.query_memory_budget()?;
            let mut vk_copy_res = None;
            for &route in &routes {
                let r = vk.bench_transfer(iterations, payload_bytes, route)?;
                println!(
                    "{:<8} {:<20} {:>10.3} {:>10.3} {:>10.3} {:>10.2}",
                    "VULKAN",
                    format!("{route:?}"),
                    r.avg_cpu_submit_ms,
                    r.avg_total_ms,
                    r.frame_stats.p99_ms,
                    r.throughput_gb_s
                );
                if route == TransferRoute::AsyncCopyQueue {
                    vk_copy_res = Some(r);
                }
            }
            if let Some(r) = vk_copy_res {
                cache.entries.push(BackendBenchmarkEntry {
                    backend: BackendKind::Vulkan,
                    gpu_name: profile.d3d12.adapter_name.clone(),
                    driver_version: format!("{}", profile.vulkan.driver_version_raw),
                    engine_version: ENGINE_VERSION.to_string(),
                    cpu_submit_ms: r.avg_cpu_submit_ms,
                    gpu_exec_ms: r.avg_total_ms,
                    upload_ms: r.avg_total_ms,
                    detile_ms: 0.0,
                    peak_vram_mb: vk_budget.local_usage_bytes / MIB,
                    peak_ram_mb: 0,
                    frame_stats: r.frame_stats,
                });
            }

            if let Some(path) = cache_path {
                cache.save(&path)?;
                println!("Saved benchmark cache: {}", path.display());
            }

            let decision = AutoBackendSelector::select(
                &profile,
                BackendPreference::Auto,
                &cache,
                SelectionConstraints {
                    require_d3d12_streamline: false,
                    vulkan_backend_ready: true,
                },
            )?;
            println!(
                "\n[XUMA-AUTO] measured decision -> {} ({})",
                decision.selected.as_str(),
                decision.reason
            );
        }
        Command::BenchDetile {
            width,
            height,
            iterations,
        } => {
            let w = (width / 8).max(1) * 8;
            let h = (height / 8).max(1) * 8;
            let texels = (w as usize) * (h as usize);
            let mib = (texels * 4) as f64 / (1024.0 * 1024.0);
            println!(
                "=== XUMA DETILE BENCHMARK ({w}x{h} = {mib:.1} MiB, {iterations} iters) ==="
            );

            let linear_ref: Vec<u32> = (0..texels)
                .map(|i| (i as u32).wrapping_mul(0x9E37_79B9) ^ 0xA5A5_5A5A)
                .collect();
            let tiled = xuma_stream::tile_morton_8x8_u32(&linear_ref, w, h);

            // 1. CPU reference detile
            let t0 = Instant::now();
            let mut cpu_out = Vec::new();
            for _ in 0..iterations {
                cpu_out = xuma_stream::detile_morton_8x8_u32(&tiled, w, h);
            }
            let cpu_avg_ms = (t0.elapsed().as_secs_f64() * 1000.0) / (iterations as f64);
            let cpu_gb_s = (mib / 1024.0) / (cpu_avg_ms / 1000.0);
            assert_eq!(cpu_out, linear_ref);

            // 2. Vulkan 1.3 SPIR-V GPU Compute detile
            let vk = VulkanDevice::new()?;
            let gpu = vk.bench_compute_detile(&tiled, &linear_ref, w, h, iterations)?;

            println!(
                "{:<22} {:>10} {:>10} {:>10} {:>10}",
                "ENGINE", "AVG_MS", "P99_MS", "GB/S", "EXACT"
            );
            println!(
                "{:<22} {:>10.3} {:>10} {:>10.2} {:>10}",
                "CPU (xuma-stream)", cpu_avg_ms, "-", cpu_gb_s, true
            );
            println!(
                "{:<22} {:>10.3} {:>10.3} {:>10.2} {:>10}",
                "VULKAN SPIR-V GPU",
                gpu.avg_ms,
                gpu.p99_ms,
                gpu.throughput_gb_s,
                gpu.verified_exact
            );
            println!(
                "Speedup (GPU vs CPU) : {:.2}x",
                cpu_avg_ms / gpu.avg_ms.max(0.0001)
            );
        }
    }
    Ok(())
}
