//! XUMA ENGINE — FASE F + FASE G: Real Hardware Ray Tracing Visual Parity (DXR 1.1 vs Vulkan RayQuery)
//! + Edge-Stopping À-Trous Denoiser Validation + Comparative CSV Benchmark Export.
//!
//! Executes on REAL GPU RT Cores in BOTH backends:
//! 1. Hardware BLAS build + TLAS build + TLAS refit (D3D12 DXR 1.1 & Vulkan VK_KHR_acceleration_structure)
//! 2. Hardware Ray Tracing Visual Dispatch (Primary + Soft RT Shadows + RT Reflections + G-Buffer)
//! 3. XUMA À-Trous Denoiser validation against a 16-spp hardware RT ground-truth reference
//! 4. Real D3D12 vs Vulkan Visual Parity (PSNR dB & SSIM) on raw and denoised GPU frames
//! 5. Mandatory CSV telemetry export (`xuma-rt-benchmark.csv`).

use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use xuma_backend_d3d12::D3D12Device;
use xuma_backend_vulkan::VulkanDevice;
use xuma_hal::Camera;
use xuma_hw::HardwareProfile;
use xuma_render::{RgbaImage, psnr_db, ssim_luminance};
use xuma_rt::{RtVisualOutput, build_rt_parity_scene, radiance_to_rgba8};

#[derive(Parser, Debug)]
#[command(name = "xuma-rt-sandbox", version, about = "XUMA Engine Hardware RT Visual Parity & Benchmark (D3D12 DXR vs Vulkan RayQuery)")]
struct Args {
    /// Render width in pixels.
    #[arg(long, default_value_t = 1280)]
    width: u32,

    /// Render height in pixels.
    #[arg(long, default_value_t = 720)]
    height: u32,

    /// Samples per pixel for the real-time denoised pass.
    #[arg(long, default_value_t = 1)]
    spp: u32,

    /// Soft directional shadow cone radius (creates realistic soft penumbras for denoiser validation).
    #[arg(long, default_value_t = 0.08)]
    shadow_softness: f32,

    /// Output directory for `.ppm` visual captures and `xuma-rt-benchmark.csv`.
    #[arg(long, default_value = "rt_out")]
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

fn query_process_vram_mb() -> f64 {
    let hw = HardwareProfile::detect();
    (hw.d3d12.local_usage_bytes as f64) / (1024.0 * 1024.0)
}

fn make_rgba_image(radiance: &[[f32; 3]], width: u32, height: u32) -> RgbaImage {
    RgbaImage {
        width,
        height,
        pixels: radiance_to_rgba8(radiance),
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    std::fs::create_dir_all(&args.out_dir)?;

    let hw = HardwareProfile::detect();
    println!("=== XUMA ENGINE — FASE F/G HARDWARE RAY TRACING VALIDATION ===");
    println!(
        "Hardware : {} ({} threads) | D3D12: {} (DXR Tier {}) | Vulkan: {} (RT: accel={}, rq={})",
        hw.cpu.brand,
        hw.cpu.logical_cores,
        hw.d3d12.adapter_name,
        hw.d3d12.raytracing_tier,
        hw.vulkan.api_version_str,
        hw.vulkan.ext_acceleration_structure,
        hw.vulkan.ext_ray_query
    );

    let scene = build_rt_parity_scene();
    let cam = Camera {
        position: [0.0, 2.0, -4.6],
        target: [0.0, 0.72, 0.0],
        up: [0.0, 1.0, 0.0],
        fov_y_radians: 55.0f32.to_radians(),
        near_z: 0.1,
        far_z: 100.0,
    };
    let light_dir = [0.55f32, 0.78, -0.45];

    println!(
        "RT Scene : {} world triangles | Resolution: {}x{} | Real-time SPP: {} | Softness: {:.3}",
        scene.triangles.len(),
        args.width,
        args.height,
        args.spp,
        args.shadow_softness
    );

    // 1. DirectX 12 DXR 1.1 Hardware Ray Tracing
    let d3d12 = D3D12Device::new()?;
    let d3d_out = d3d12.render_dxr_scene(
        &scene,
        &cam,
        light_dir,
        args.width,
        args.height,
        args.spp,
        args.shadow_softness,
        42,
    )?;
    let d3d_vram_mb = query_process_vram_mb();
    let d3d_ram_mb = query_process_ram_mb();

    // 16-spp hardware RT ground-truth reference on D3D12 RT Cores to measure real denoiser gain!
    let d3d_ref = d3d12.render_dxr_scene(
        &scene,
        &cam,
        light_dir,
        args.width,
        args.height,
        16,
        args.shadow_softness,
        42,
    )?;
    let ref_img = make_rgba_image(&d3d_ref.radiance, args.width, args.height);
    ref_img.write_ppm(args.out_dir.join("rt_ref_16spp.ppm"))?;
    drop(d3d12);

    println!("D3D12 DXR complete: blas={:.3}ms tlas={:.3}ms refit={:.3}ms dispatch={:.3}ms", d3d_out.blas_build_ms, d3d_out.tlas_build_ms, d3d_out.tlas_refit_ms, d3d_out.rt_dispatch_ms);

    // 2. Vulkan VK_KHR_acceleration_structure + VK_KHR_ray_query Hardware Ray Tracing
    let vulkan = VulkanDevice::new()?;
    let vk_out = match vulkan.render_vulkan_rt_scene(
        &scene,
        &cam,
        light_dir,
        args.width,
        args.height,
        args.spp,
        args.shadow_softness,
        42,
    ) {
        Ok(o) => o,
        Err(e) => {
            println!("VULKAN RT ERROR: {e:?}");
            return Err(e.into());
        }
    };
    let vk_vram_mb = query_process_vram_mb();
    let vk_ram_mb = query_process_ram_mb();
    drop(vulkan);

    // 3. GPU Compute Edge-Stopping À-Trous Denoiser (already executed on GPU in < 1 ms!)
    let d3d_den_ms = d3d_out.gpu_denoise_ms;
    let vk_den_ms = vk_out.gpu_denoise_ms;

    // 4. Convert & save PPMs
    let d3d_raw_img = make_rgba_image(&d3d_out.radiance, args.width, args.height);
    let d3d_den_img = make_rgba_image(&d3d_out.denoised_radiance, args.width, args.height);
    let vk_raw_img = make_rgba_image(&vk_out.radiance, args.width, args.height);
    let vk_den_img = make_rgba_image(&vk_out.denoised_radiance, args.width, args.height);

    d3d_raw_img.write_ppm(args.out_dir.join("rt_d3d12_raw.ppm"))?;
    d3d_den_img.write_ppm(args.out_dir.join("rt_d3d12_denoised.ppm"))?;
    vk_raw_img.write_ppm(args.out_dir.join("rt_vulkan_raw.ppm"))?;
    vk_den_img.write_ppm(args.out_dir.join("rt_vulkan_denoised.ppm"))?;

    // 5. Real Visual Parity & Denoiser Quality Metrics
    let raw_psnr = psnr_db(&d3d_raw_img, &vk_raw_img);
    let raw_ssim = ssim_luminance(&d3d_raw_img, &vk_raw_img);
    let den_psnr = psnr_db(&d3d_den_img, &vk_den_img);
    let den_ssim = ssim_luminance(&d3d_den_img, &vk_den_img);

    let d3d_vs_ref_raw = psnr_db(&d3d_raw_img, &ref_img);
    let d3d_vs_ref_den = psnr_db(&d3d_den_img, &ref_img);
    let vk_vs_ref_raw = psnr_db(&vk_raw_img, &ref_img);
    let vk_vs_ref_den = psnr_db(&vk_den_img, &ref_img);

    let d3d_den_gain = d3d_vs_ref_den - d3d_vs_ref_raw;
    let vk_den_gain = vk_vs_ref_den - vk_vs_ref_raw;

    println!("\n=== XUMA RT VISUAL PARITY (D3D12 DXR 1.1 vs Vulkan VK_KHR_ray_query) ===");
    println!("Raw RT Parity      : PSNR = {raw_psnr:.2} dB | SSIM = {raw_ssim:.5}");
    println!("Denoised RT Parity : PSNR = {den_psnr:.2} dB | SSIM = {den_ssim:.5}");
    println!(
        "Denoiser Gain D3D12: {d3d_vs_ref_raw:.2} dB (raw) -> {d3d_vs_ref_den:.2} dB (denoised) | +{d3d_den_gain:.2} dB vs 16-spp ref"
    );
    println!(
        "Denoiser Gain VK   : {vk_vs_ref_raw:.2} dB (raw) -> {vk_vs_ref_den:.2} dB (denoised) | +{vk_den_gain:.2} dB vs 16-spp ref"
    );

    // 6. Export FASE F + FASE G CSV Benchmark
    let csv_path = args.out_dir.join("xuma-rt-benchmark.csv");
    let mut csv = String::from(
        "backend,gpu,width,height,spp,triangles,blas_bytes,tlas_bytes,blas_build_ms,tlas_build_ms,tlas_refit_ms,rt_dispatch_ms,denoise_ms,gpu_rt_fps,vram_used_mb,ram_used_mb,parity_raw_psnr_db,parity_raw_ssim,parity_den_psnr_db,parity_den_ssim,denoiser_gain_db\n",
    );
    let append_row = |csv: &mut String, out: &RtVisualOutput, den_ms: f64, vram: f64, ram: f64, gain: f64| {
        let gpu_fps = if out.rt_dispatch_ms > 0.0 {
            1000.0 / out.rt_dispatch_ms
        } else {
            0.0
        };
        csv.push_str(&format!(
            "{:?},{},{},{},{},{},{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.2},{:.1},{:.1},{:.2},{:.5},{:.2},{:.5},{:.2}\n",
            out.backend,
            out.gpu_name.replace(',', " "),
            out.width,
            out.height,
            out.spp,
            out.triangle_count,
            out.blas_bytes,
            out.tlas_bytes,
            out.blas_build_ms,
            out.tlas_build_ms,
            out.tlas_refit_ms,
            out.rt_dispatch_ms,
            den_ms,
            gpu_fps,
            vram,
            ram,
            raw_psnr,
            raw_ssim,
            den_psnr,
            den_ssim,
            gain
        ));
    };
    append_row(&mut csv, &d3d_out, d3d_den_ms, d3d_vram_mb, d3d_ram_mb, d3d_den_gain);
    append_row(&mut csv, &vk_out, vk_den_ms, vk_vram_mb, vk_ram_mb, vk_den_gain);

    std::fs::write(&csv_path, &csv)?;
    println!("\nCSV Benchmark exported to: {}", csv_path.display());
    println!("{csv}");

    Ok(())
}
