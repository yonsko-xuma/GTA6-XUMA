# XUMA — Xbox Unified Memory Architecture for PC (C++20 / DirectX 12 SDK)

**XUMA** is a clean-room, MIT-licensed C++20 logical unified memory orchestration SDK for DirectX 12 on Windows (vendor-neutral across NVIDIA, AMD, and Intel). Inspired by the Xbox Series X memory model, XUMA coordinates **Dedicated GPU VRAM** and **System RAM** without pretending they are physically identical — respecting real DXGI budgets, WDDM residency, PCIe bandwidth, and Windows commit headroom.

## Key Capabilities

1. **Device Manager & Live Budget Telemetry (`DeviceManager`)**
   - DXGI 1.6 / DirectX 12 hardware discovery, ReBAR (`OPTIONS16`), Tiled Resources Tier 1–4, DXR, Mesh Shaders, and UMA detection.
   - Real-time DXGI Local/Non-Local budget + Windows physical/commit headroom pressure classification (`Normal`, `Elevated`, `High`, `Critical`).
   - **External Engine Attach Mode**: Attach non-destructively to a host game engine's existing `ID3D12Device*`, `IDXGIAdapter3*`, and `ID3D12CommandQueue*` (zero cross-device copies).
2. **Multi-Queue Sync & Deferred Retirement (`SynchronizationManager`)**
   - Independent `Direct`, `Copy`, and `Compute` timeline fences, GPU-side waits, TDR (`UINT64_MAX`) detection, and fence-guarded deferred COM/memory retirement.
3. **O(1) TLSF Sub-Allocator & Segregated Residency Pools (`MemoryManager`)**
   - Two-Level Segregated Fit sub-allocator with arbitrary alignment & immediate coalescing.
   - Heaps segregated by `MemoryTier` (`VramLocal`, `VramUploadReBar`, `SystemCoherent`, `SystemBacking`) and `ResidencyClass` (`Pinned`/`High`/`Normal`/`Low`) with WDDM `SetResidencyPriority`, `Evict()`, `MakeResident()`, and `trim_empty_pools()`.
4. **Async PCIe Transfer & 64-Byte Dirty-Chunk Engine (`TransferManager`)**
   - Dedicated Copy Queue, 16-slot command allocator ring, write-combined staging ring, anti-TDR chunking, per-frame PCIe throttling.
   - 64-byte FNV-1a dirty-chunk deduplication (skips 100% of unchanged bytes) + full `CopyTextureRegion` 2D texture upload/readback with automatic 256B/512B alignment.
5. **Unified Resource Manager, Async Prefetch & 64 KiB Tiled Streaming (`ResourceManager`)**
   - Manages `Buffer`, `Texture2D` (full mip chain), and `TiledStreamingBuffer` (`CreateReservedResource` + `UpdateTileMappings` 64 KiB tiles).
   - Lossless LRU demotion from VRAM -> Cold RAM and transparent on-demand or **background async worker prefetch** back to VRAM.
6. **Real-Time Telemetry Profiler & Stable C ABI v2 (`XumaProfiler` + `xuma.dll`)**
   - Per-frame ring recorder exporting **JSON**, **CSV**, and **Chrome Trace (`chrome://tracing` / Perfetto)**.
   - 25 exported C ABI symbols in `xuma.dll` for drop-in integration from C, C++, Rust, C#, Unreal, or Unity.

## Build & Run (MSVC x64 / C++20 `/W4 /WX`)

```bat
build.bat
build\xuma_tests.exe
build\xuma_diag.exe
build\xuma_demo.exe
```

## License

MIT License — see [LICENSE](LICENSE).
