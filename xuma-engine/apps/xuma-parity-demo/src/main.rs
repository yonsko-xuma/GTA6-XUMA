//! XUMA ENGINE — FASE D + FASE E: Real 3D GPU Rasterization & D3D12 vs Vulkan Visual Parity Demo.
//!
//! Renders the exact same 3D PBR scene on both DirectX 12 and Vulkan:
//! - Movable 3D camera (WASD + Q/E + Arrow keys, ESC to close)
//! - Floor plane + Metallic gold cube + Dielectric cyan cube + Transparent glass panel
//! - Real 256x256 9-mip Albedo texture + 256x256 9-mip Normal map
//! - Directional lighting, specular Fresnel, depth buffer (`D32_FLOAT` / `D32_SFLOAT`), alpha blending
//! - GPU backbuffer readback to `.ppm` + real PSNR (dB) and SSIM comparison between D3D12 and Vulkan
//! - Mandatory CSV telemetry export (FPS, frametime, p95, p99, 1% low, stutters, VRAM, RAM, render_ms, upload_ms).

mod window;

use std::path::PathBuf;
use std::time::Instant;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use tracing::info;
use xuma_backend_d3d12::raster3d::D3D12Raster3D;
use xuma_backend_vulkan::raster3d::VulkanRaster3D;
use xuma_hal::{BackendKind, SwapchainDesc, TextureFormat};
use xuma_hw::HardwareProfile;
use xuma_render::scene::ParityScene;
use xuma_render::{RgbaImage, psnr_db, ssim_luminance};
use xuma_telemetry::{FrameTimeRecorder, FrameTimeStats};

use crate::window::{CameraController, NativeWindow};

#[derive(Copy, Clone, Debug, ValueEnum)]
enum BackendArg {
    D3d12,
    Vulkan,
    Both,
}

#[derive(Parser, Debug)]
#[command(name = "xuma-parity-demo", version, about = "XUMA Engine 3D PBR Parity Demo (D3D12 vs Vulkan)")]
struct Args {
    /// Backend to execute: d3d12, vulkan, or both (sequential parity test).
    #[arg(long, value_enum, default_value_t = BackendArg::Both)]
    backend: BackendArg,

    /// Window width in pixels.
    #[arg(long, default_value_t = 1280)]
    width: u32,

    /// Window height in pixels.
    #[arg(long, default_value_t = 720)]
    height: u32,

    /// Enable VSync (default: false for raw FPS/frametime measurement).
    #[arg(long, default_value_t = false)]
    vsync: bool,

    /// Automated smoke/parity mode: render N frames per backend, capture frame, export CSV, exit cleanly.
    #[arg(long)]
    smoke_frames: Option<u64>,

    /// Output directory for captured `.ppm` frames and CSV telemetry.
    #[arg(long, default_value = "parity_out")]
    out_dir: PathBuf,
}

struct BackendRunResult {
    backend: BackendKind,
    gpu_name: String,
    width: u32,
    height: u32,
    upload_ms: f64,
    vram_used_mb: f64,
    ram_used_mb: f64,
    stats: FrameTimeStats,
    captured: Option<RgbaImage>,
}

fn query_process_ram_mb() -> f64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    if ok != 0 {
        (pmc.WorkingSetSize as f64) / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

fn query_process_vram_mb() -> f64 {
    let hw = HardwareProfile::detect();
    (hw.d3d12.local_usage_bytes as f64) / (1024.0 * 1024.0)
}

fn run_single_backend(
    backend: BackendKind,
    scene: &ParityScene,
    args: &Args,
) -> Result<BackendRunResult> {
    let title = format!("XUMA ENGINE — 3D Parity ({backend:?})");
    let mut win = NativeWindow::create(&title, args.width, args.height)?;
    let (w, h) = win.dimensions();
    let sc_desc = SwapchainDesc {
        width: w,
        height: h,
        format: TextureFormat::Rgba8Unorm,
        buffer_count: 3,
        vsync: args.vsync,
    };

    enum ActiveRenderer {
        D3d12(D3D12Raster3D),
        Vulkan(VulkanRaster3D),
    }

    let mut renderer = match backend {
        BackendKind::D3D12 => ActiveRenderer::D3d12(D3D12Raster3D::new(win.handle(), sc_desc, scene)?),
        BackendKind::Vulkan => ActiveRenderer::Vulkan(VulkanRaster3D::new(win.handle(), sc_desc, scene)?),
    };

    let upload_ms = match &renderer {
        ActiveRenderer::D3d12(r) => r.upload_ms,
        ActiveRenderer::Vulkan(r) => r.upload_ms,
    };

    let mut cam_ctrl = CameraController::default();
    let light_dir = [0.55f32, 0.78, -0.45];
    let mut recorder = FrameTimeRecorder::new(4096);
    let mut last_tick = Instant::now();
    let mut last_title_update = Instant::now();
    let mut gpu_name = String::new();
    let mut captured: Option<RgbaImage> = None;
    let mut frame: u64 = 0;

    let capture_frame = args.smoke_frames.map(|n| n.saturating_sub(1).max(1));

    while win.poll_events() {
        let dt = last_tick.elapsed().as_secs_f32();
        last_tick = Instant::now();

        // Keep camera locked in deterministic smoke mode for exact pixel parity!
        if args.smoke_frames.is_none() {
            cam_ctrl.update(dt);
        }

        if let Some((nw, nh)) = win.take_resize() {
            match &mut renderer {
                ActiveRenderer::D3d12(r) => r.resize(nw, nh)?,
                ActiveRenderer::Vulkan(r) => r.resize(nw, nh)?,
            }
        }

        let want_capture = capture_frame == Some(frame);
        let cam = cam_ctrl.to_camera();

        let res = match &mut renderer {
            ActiveRenderer::D3d12(r) => r.render_scene(scene, &cam, light_dir, want_capture),
            ActiveRenderer::Vulkan(r) => r.render_scene(scene, &cam, light_dir, want_capture),
        };

        let (report, img) = match res {
            Ok(pair) => pair,
            Err(xuma_hal::HalError::SwapchainOutOfDate) => {
                let (cw, ch) = win.dimensions();
                match &mut renderer {
                    ActiveRenderer::D3d12(r) => r.resize(cw, ch)?,
                    ActiveRenderer::Vulkan(r) => r.resize(cw, ch)?,
                }
                continue;
            }
            Err(e) => return Err(e.into()),
        };

        gpu_name = report.gpu_name.clone();
        // Exclude the GPU readback stall frame from frametime distribution stats
        if !want_capture {
            recorder.push_ms(report.frame_time_ms);
        }
        if let Some(cap) = img {
            captured = Some(cap);
        }

        frame += 1;
        if last_title_update.elapsed().as_millis() >= 250 || frame == 1 {
            let stats = recorder.compute_stats();
            let hud = format!(
                "XUMA ENGINE | Backend: {:?} | GPU: {} | {}x{} | {:.2} ms ({:.0} FPS) | WASD+Arrows",
                report.backend, report.gpu_name, report.width, report.height, report.frame_time_ms, stats.avg_fps
            );
            win.set_title(&hud);
            last_title_update = Instant::now();
        }

        if let Some(limit) = args.smoke_frames {
            if frame >= limit {
                break;
            }
        }
    }

    let vram_used_mb = query_process_vram_mb();
    let ram_used_mb = query_process_ram_mb();

    match &mut renderer {
        ActiveRenderer::D3d12(r) => r.wait_idle()?,
        ActiveRenderer::Vulkan(r) => r.wait_idle()?,
    }
    drop(renderer);

    let (fw, fh) = win.dimensions();
    let stats = recorder.compute_stats();
    info!(
        backend = ?backend,
        gpu = %gpu_name,
        res = format!("{fw}x{fh}"),
        frames = frame,
        upload_ms = format!("{upload_ms:.2}"),
        avg_fps = format!("{:.1}", stats.avg_fps),
        avg_ms = format!("{:.3}", stats.avg_ms),
        p95_ms = format!("{:.3}", stats.p95_ms),
        p99_ms = format!("{:.3}", stats.p99_ms),
        low1_fps = format!("{:.1}", stats.one_percent_low_fps),
        stutters = stats.stutter_count,
        vram_mb = format!("{vram_used_mb:.1}"),
        ram_mb = format!("{ram_used_mb:.1}"),
        "XUMA 3D parity run complete"
    );

    Ok(BackendRunResult {
        backend,
        gpu_name,
        width: fw,
        height: fh,
        upload_ms,
        vram_used_mb,
        ram_used_mb,
        stats,
        captured,
    })
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    std::fs::create_dir_all(&args.out_dir)?;

    let scene = ParityScene::build();
    info!(
        meshes = scene.meshes.len(),
        objects = scene.objects.len(),
        albedo_mips = scene.albedo_mips.len(),
        normal_mips = scene.normal_mips.len(),
        "Built XUMA 3D PBR ParityScene"
    );

    let backends = match args.backend {
        BackendArg::D3d12 => vec![BackendKind::D3D12],
        BackendArg::Vulkan => vec![BackendKind::Vulkan],
        BackendArg::Both => vec![BackendKind::D3D12, BackendKind::Vulkan],
    };

    let mut results = Vec::new();
    for b in backends {
        let res = run_single_backend(b, &scene, &args)?;
        if let Some(ref img) = res.captured {
            let fname = match b {
                BackendKind::D3D12 => "parity_d3d12.ppm",
                BackendKind::Vulkan => "parity_vulkan.ppm",
            };
            let path = args.out_dir.join(fname);
            img.write_ppm(&path)?;
            info!(path = %path.display(), width = img.width, height = img.height, "Saved captured GPU frame");
        }
        results.push(res);
    }

    // Visual parity PSNR / SSIM between D3D12 and Vulkan
    let mut parity_psnr: Option<f64> = None;
    let mut parity_ssim: Option<f64> = None;
    if results.len() == 2 {
        if let (Some(img_d3d), Some(img_vk)) = (&results[0].captured, &results[1].captured) {
            let psnr = psnr_db(img_d3d, img_vk);
            let ssim = ssim_luminance(img_d3d, img_vk);
            parity_psnr = Some(psnr);
            parity_ssim = Some(ssim);
            println!(
                "\n=== XUMA VISUAL PARITY (D3D12 vs Vulkan) ===\nResolution : {}x{}\nPSNR       : {:.2} dB\nSSIM       : {:.5}\n",
                img_d3d.width, img_d3d.height, psnr, ssim
            );
        }
    }

    // Export mandatory CSV telemetry
    let csv_path = args.out_dir.join("xuma-parity-telemetry.csv");
    let mut csv = String::from(
        "backend,gpu,width,height,samples,avg_fps,avg_ms,p95_ms,p99_ms,one_pct_low_fps,stutters,vram_used_mb,ram_used_mb,upload_ms,psnr_db,ssim\n",
    );
    for r in &results {
        csv.push_str(&format!(
            "{:?},{},{},{},{},{:.2},{:.3},{:.3},{:.3},{:.2},{},{:.1},{:.1},{:.3},{},{}\n",
            r.backend,
            r.gpu_name.replace(',', " "),
            r.width,
            r.height,
            r.stats.sample_count,
            r.stats.avg_fps,
            r.stats.avg_ms,
            r.stats.p95_ms,
            r.stats.p99_ms,
            r.stats.one_percent_low_fps,
            r.stats.stutter_count,
            r.vram_used_mb,
            r.ram_used_mb,
            r.upload_ms,
            parity_psnr.map(|v| format!("{v:.2}")).unwrap_or_default(),
            parity_ssim.map(|v| format!("{v:.5}")).unwrap_or_default(),
        ));
    }
    std::fs::write(&csv_path, &csv)?;
    println!("CSV Telemetry exported to: {}", csv_path.display());
    println!("{csv}");

    Ok(())
}
