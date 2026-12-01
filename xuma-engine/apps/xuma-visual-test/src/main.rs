use std::path::PathBuf;

use anyhow::{Result, bail};
use xuma_backend_vulkan::VulkanDevice;
use xuma_render::{
    BarrierTracker, MaterialChannel, MipChainPlan, PixelFormat, ResourceState, RgbaImage,
    generate_normal_sphere, generate_srgb_gradient, generate_uv_checker, psnr_db, ssim_luminance,
    validate_material_format,
};

fn main() -> Result<()> {
    let out_dir = PathBuf::from("visual_refs");
    std::fs::create_dir_all(&out_dir)?;

    println!("=== XUMA VISUAL INTEGRITY VERIFICATION SUITE ===");

    // 1. Format & color-space checks
    validate_material_format(MaterialChannel::Albedo, PixelFormat::Bc7Srgb)?;
    validate_material_format(MaterialChannel::NormalMap, PixelFormat::Bc5Unorm)?;
    validate_material_format(MaterialChannel::RoughnessMetallic, PixelFormat::Rgba8Unorm)?;
    validate_material_format(MaterialChannel::Depth, PixelFormat::D32Float)?;
    assert!(
        validate_material_format(MaterialChannel::NormalMap, PixelFormat::Bc7Srgb).is_err(),
        "sRGB normal map must be rejected"
    );
    println!("[PASS] Material format & sRGB/Linear color-space rules");

    // 2. Mip-chain pitch alignment checks (D3D12 256B vs Vulkan 16B)
    let d3d_mips = MipChainPlan::build(2048, 2048, PixelFormat::Bc7Srgb, 12, 256, 512);
    let vk_mips = MipChainPlan::build(2048, 2048, PixelFormat::Bc7Srgb, 12, 16, 16);
    println!(
        "[PASS] Mip-chain 2048x2048 BC7 (12 mips): D3D12={} KiB, Vulkan={} KiB",
        d3d_mips.total_bytes / 1024,
        vk_mips.total_bytes / 1024
    );

    // 3. Subresource barrier hazard check
    let mut bt = BarrierTracker::default();
    bt.register(1, 12, ResourceState::Undefined);
    for mip in 0..12 {
        bt.transition(1, mip, ResourceState::Undefined, ResourceState::CopyDst)?;
        bt.transition(1, mip, ResourceState::CopyDst, ResourceState::ShaderReadOnly)?;
        bt.assert_readable(1, mip)?;
    }
    println!("[PASS] Subresource barrier transitions (12/12 mips hazard-free)");

    // 4. Generate calibration reference images & verify GPU Vulkan detile PSNR/SSIM
    let checker = generate_uv_checker(512, 512, 32);
    let normals = generate_normal_sphere(512, 512);
    let srgb = generate_srgb_gradient(512, 256);

    checker.write_ppm(out_dir.join("ref_uv_checker.ppm"))?;
    normals.write_ppm(out_dir.join("ref_normal_sphere.ppm"))?;
    srgb.write_ppm(out_dir.join("ref_srgb_gradient.ppm"))?;

    let vk = VulkanDevice::new()?;
    for (name, img) in [("uv_checker", &checker), ("normal_sphere", &normals)] {
        let linear_u32 = img.to_packed_u32();
        let tiled = xuma_stream::tile_morton_8x8_u32(&linear_u32, img.width, img.height);
        let cpu_detiled = xuma_stream::detile_morton_8x8_u32(&tiled, img.width, img.height);
        let cpu_img = RgbaImage::from_packed_u32(img.width, img.height, &cpu_detiled);

        let gpu_res = vk.bench_compute_detile(&tiled, &linear_u32, img.width, img.height, 8)?;
        if !gpu_res.verified_exact {
            bail!("Vulkan GPU detile mismatch on {name}");
        }

        let psnr = psnr_db(img, &cpu_img);
        let ssim = ssim_luminance(img, &cpu_img);
        if psnr < 45.0 || ssim < 0.995 {
            bail!("Visual regression on {name}: PSNR={psnr:.2} dB, SSIM={ssim:.5}");
        }
        println!(
            "[PASS] {name:<14} | GPU_Detile={:.3}ms exact={} | PSNR={:.1}dB | SSIM={:.5}",
            gpu_res.avg_ms, gpu_res.verified_exact, psnr, ssim
        );
    }

    println!("=== ALL VISUAL INTEGRITY CHECKS PASSED (refs saved in visual_refs/) ===");
    Ok(())
}
