mod window;

use std::path::Path;

use anyhow::Result;
use clap::Parser;
use xuma_backend_d3d12::swapchain::D3D12SwapchainRenderer;
use xuma_backend_vulkan::swapchain::VulkanSwapchainRenderer;
use xuma_core::{BenchmarkCache, CoreError, SelectionConstraints, XumaEngine};
use xuma_hal::{BackendKind, BackendPreference, GfxRenderer, HalError, SwapchainDesc, TextureFormat};
use xuma_mem::MemoryPolicyMode;

use crate::window::NativeWindow;

#[derive(Parser)]
#[command(
    name = "xuma-first-frame",
    version,
    about = "XUMA Engine First Frame: real Win32 window + D3D12 & Vulkan Clear/Present/Resize/Shutdown"
)]
struct Cli {
    /// Backend selection: auto, d3d12, vulkan
    #[arg(long, default_value = "auto")]
    backend: String,
    /// Initial window width
    #[arg(long, default_value_t = 1280)]
    width: u32,
    /// Initial window height
    #[arg(long, default_value_t = 720)]
    height: u32,
    /// Disable vsync (present immediately)
    #[arg(long, default_value_t = false)]
    no_vsync: bool,
    /// Optional frame limit for automated smoke verification (0 = run until window closed)
    #[arg(long, default_value_t = 0)]
    smoke_frames: u64,
    /// Trigger an automated real Win32 resize mid-run to validate swapchain recreation
    #[arg(long, default_value_t = false)]
    test_resize: bool,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let pref = BackendPreference::parse(&cli.backend);
    let cache = BenchmarkCache::load_or_default(Path::new("xuma-bench-cache.toml"));

    let mut engine = XumaEngine::bootstrap(
        pref,
        MemoryPolicyMode::Auto,
        &cache,
        SelectionConstraints {
            require_d3d12_streamline: false,
            vulkan_backend_ready: true,
        },
    )?;

    let chosen = engine.decision.selected;
    tracing::info!(
        backend = chosen.as_str(),
        reason = %engine.decision.reason,
        "XUMA ENGINE starting xuma-first-frame"
    );

    let mut win = NativeWindow::create("XUMA ENGINE — Initializing...", cli.width, cli.height)?;
    let (w, h) = win.dimensions();
    let sc_desc = SwapchainDesc {
        width: w,
        height: h,
        buffer_count: 3,
        format: TextureFormat::Rgba8Unorm,
        vsync: !cli.no_vsync,
    };

    let renderer: Box<dyn GfxRenderer> = match chosen {
        BackendKind::D3D12 => Box::new(D3D12SwapchainRenderer::new(win.handle(), sc_desc)?),
        BackendKind::Vulkan => Box::new(VulkanSwapchainRenderer::new(win.handle(), sc_desc)?),
    };
    engine.attach_renderer(renderer);

    tracing::info!(
        backend = engine.active_backend().as_str(),
        gpu = %engine.active_gpu_name(),
        width = w,
        height = h,
        vsync = !cli.no_vsync,
        "Swapchain created and attached to XumaEngine"
    );

    let mut frame: u64 = 0;
    let mut resized_count: u32 = 0;

    while win.poll_events() {
        if cli.test_resize && frame == 20 {
            let (rw, rh) = (960, 540);
            tracing::info!(target_w = rw, target_h = rh, "Triggering live Win32 window resize test");
            win.request_resize(rw, rh);
        }

        if let Some((nw, nh)) = win.take_resize() {
            engine.resize(nw, nh)?;
            resized_count += 1;
            tracing::info!(width = nw, height = nh, resized_count, "Swapchain resized cleanly");
        }

        // Smooth animated clear color to visibly prove live GPU presentation.
        let t = (frame as f32) * 0.04;
        let clear = [
            0.08 + 0.06 * t.sin().abs(),
            0.14 + 0.10 * (t + 2.0).sin().abs(),
            0.24 + 0.14 * (t + 4.0).sin().abs(),
            1.0,
        ];

        match engine.present_clear_frame(clear) {
            Ok(report) => {
                frame = report.frame_index;
                if frame == 1 || frame.is_multiple_of(10) {
                    let title = format!(
                        "XUMA ENGINE | Backend: {} | GPU: {} | Resolution: {}x{} | Frame time: {:.2} ms",
                        report.backend.as_str(),
                        report.gpu_name,
                        report.width,
                        report.height,
                        report.frame_time_ms
                    );
                    win.set_title(&title);
                }
                if frame == 1 || frame == 25 || (cli.smoke_frames > 0 && frame == cli.smoke_frames) {
                    let mem = engine.query_live_memory().unwrap_or_default();
                    tracing::info!(
                        frame,
                        backend = report.backend.as_str(),
                        gpu = %report.gpu_name,
                        res = format_args!("{}x{}", report.width, report.height),
                        frame_ms = format_args!("{:.3}", report.frame_time_ms),
                        vram_used_mb = mem.local_usage_bytes >> 20,
                        vram_budget_mb = mem.local_budget_bytes >> 20,
                        "Presented GPU frame"
                    );
                }
            }
            Err(CoreError::Hal(HalError::SwapchainOutOfDate)) => {
                let (cw, ch) = win.dimensions();
                tracing::warn!(width = cw, height = ch, "Swapchain out of date — recreating");
                engine.resize(cw, ch)?;
                resized_count += 1;
            }
            Err(e) => return Err(e.into()),
        }

        if cli.smoke_frames > 0 && frame >= cli.smoke_frames {
            break;
        }
    }

    let stats = engine.frame_stats();
    tracing::info!(
        backend = engine.active_backend().as_str(),
        gpu = %engine.active_gpu_name(),
        frames = frame,
        resizes = resized_count,
        avg_ms = format_args!("{:.3}", stats.avg_ms),
        p95_ms = format_args!("{:.3}", stats.p95_ms),
        p99_ms = format_args!("{:.3}", stats.p99_ms),
        avg_fps = format_args!("{:.1}", stats.avg_fps),
        "Beginning clean GPU shutdown"
    );

    // Explicit GPU drain + swapchain teardown BEFORE NativeWindow drops HWND.
    engine.shutdown()?;
    drop(win);
    tracing::info!("Shutdown complete — zero pending GPU work or leaked handles");
    Ok(())
}
