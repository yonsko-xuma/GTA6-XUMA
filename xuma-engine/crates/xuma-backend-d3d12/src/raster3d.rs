//! XUMA DirectX 12 3D PBR Rasterizer (`xuma-backend-d3d12/src/raster3d.rs`).
//!
//! Real GPU 3D rendering:
//! - HLSL VS/PS compiled via `D3DCompile` (column-major matrices matching Vulkan 1:1)
//! - 256x256 9-mip Albedo Texture + 256x256 9-mip Normal Map Texture (`CopyTextureRegion`)
//! - `D32_FLOAT` Depth Buffer + DSV heap
//! - Opaque PSO + Alpha-Blended Transparent PSO
//! - Optional GPU backbuffer readback into [`RgbaImage`] for PSNR/SSIM visual parity testing.

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, PCSTR};
use xuma_hal::{
    BackendKind, Camera, FramePresentReport, HalError, MemoryBudgetInfo, SwapchainDesc, Vertex,
    WindowHandle,
};
use xuma_render::RgbaImage;
use xuma_render::scene::{
    DrawUniforms, ParityScene, mat4_look_at_lh, mat4_mul, mat4_perspective_lh_zo, mat4_trs_y,
};

const MAX_DRAWS_PER_FRAME: usize = 16;

const PBR_HLSL: &str = r#"
cbuffer DrawCB : register(b0) {
    float4x4 mvp;
    float4x4 model;
    float4 cam_pos;
    float4 light_dir;
    float4 base_color;
    float4 pbr_params; // x=metallic, y=roughness, z=alpha, w=use_normal_map
    float4 _pad[4];
};

Texture2D albedo_tex : register(t0);
Texture2D normal_tex : register(t1);
SamplerState main_samp : register(s0);

struct VSIn {
    float3 pos : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD0;
    float4 tangent : TANGENT;
};

struct VSOut {
    float4 clip_pos : SV_POSITION;
    float3 world_pos : TEXCOORD0;
    float3 world_normal : TEXCOORD1;
    float2 uv : TEXCOORD2;
    float3 world_tangent : TEXCOORD3;
};

VSOut VSMain(VSIn i) {
    VSOut o;
    float4 wp = mul(model, float4(i.pos, 1.0));
    o.clip_pos = mul(mvp, float4(i.pos, 1.0));
    o.world_pos = wp.xyz;
    o.world_normal = normalize(mul((float3x3)model, i.normal));
    o.world_tangent = normalize(mul((float3x3)model, i.tangent.xyz));
    o.uv = i.uv;
    return o;
}

float4 PSMain(VSOut i) : SV_TARGET {
    float3 tex_col = albedo_tex.Sample(main_samp, i.uv).rgb;
    float3 albedo = tex_col * base_color.rgb;

    float3 N = normalize(i.world_normal);
    if (pbr_params.w > 0.5) {
        float3 T = normalize(i.world_tangent - N * dot(i.world_tangent, N));
        float3 B = cross(N, T);
        float3 nm = normal_tex.Sample(main_samp, i.uv).rgb * 2.0 - 1.0;
        N = normalize(T * nm.x + B * nm.y + N * max(nm.z, 0.1));
    }

    float3 L = normalize(light_dir.xyz);
    float3 V = normalize(cam_pos.xyz - i.world_pos);
    float3 H = normalize(L + V);

    float ndotl = max(dot(N, L), 0.0);
    float ndoth = max(dot(N, H), 0.0);
    float ndotv = max(dot(N, V), 0.0);

    float metallic = pbr_params.x;
    float rough = clamp(pbr_params.y, 0.08, 1.0);
    float shininess = lerp(96.0, 8.0, rough);

    float3 F0 = lerp(float3(0.04, 0.04, 0.04), albedo, metallic);
    float fresnel = pow(1.0 - ndotv, 5.0);
    float3 F = F0 + (1.0 - F0) * fresnel;

    float3 diffuse = albedo * (1.0 - metallic) * ndotl * 0.85;
    float3 spec = F * pow(ndoth, shininess) * (1.4 - rough * 0.8) * (ndotl > 0.0 ? 1.0 : 0.0);
    float3 ambient = albedo * float3(0.16, 0.19, 0.24);

    float3 col = saturate(ambient + diffuse + spec);
    return float4(col, pbr_params.z);
}
"#;

struct GpuMesh {
    _vb: ID3D12Resource,
    _ib: ID3D12Resource,
    vb_view: D3D12_VERTEX_BUFFER_VIEW,
    ib_view: D3D12_INDEX_BUFFER_VIEW,
    index_count: u32,
}

pub struct D3D12Raster3D {
    adapter: IDXGIAdapter3,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    swapchain: IDXGISwapChain3,
    rtv_heap: ID3D12DescriptorHeap,
    rtv_stride: usize,
    dsv_heap: ID3D12DescriptorHeap,
    srv_heap: ID3D12DescriptorHeap,
    backbuffers: Vec<ID3D12Resource>,
    depth_buffer: ID3D12Resource,
    root_sig: ID3D12RootSignature,
    opaque_pso: ID3D12PipelineState,
    blend_pso: ID3D12PipelineState,
    meshes: Vec<GpuMesh>,
    _albedo_tex: ID3D12Resource,
    _normal_tex: ID3D12Resource,
    cb_buf: ID3D12Resource,
    cb_ptr: *mut u8,
    cb_gpu_base: u64,
    allocators: Vec<ID3D12CommandAllocator>,
    cmd_list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_values: Vec<u64>,
    next_fence: u64,
    event: HANDLE,
    gpu_name: String,
    width: u32,
    height: u32,
    buffer_count: u32,
    vsync: bool,
    frame_index: u64,
    pub upload_ms: f64,
}

impl D3D12Raster3D {
    pub fn new(window: WindowHandle, desc: SwapchainDesc, scene: &ParityScene) -> Result<Self, HalError> {
        let t_up = Instant::now();
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }
            .map_err(|e| HalError::Backend(format!("CreateDXGIFactory1: {e}")))?;

        let mut best: Option<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)> = None;
        let mut idx = 0u32;
        loop {
            let a = match unsafe { factory.EnumAdapters1(idx) } {
                Ok(a) => a,
                Err(_) => break,
            };
            idx += 1;
            let Ok(d) = (unsafe { a.GetDesc1() }) else {
                continue;
            };
            if (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|(_, prev)| d.DedicatedVideoMemory > prev.DedicatedVideoMemory)
            {
                best = Some((a, d));
            }
        }
        let (adapter1, adesc) = best.ok_or(HalError::BackendUnavailable(BackendKind::D3D12))?;
        let adapter: IDXGIAdapter3 = adapter1
            .cast()
            .map_err(|e| HalError::Backend(format!("IDXGIAdapter3: {e}")))?;
        let name_len = adesc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(adesc.Description.len());
        let gpu_name = String::from_utf16_lossy(&adesc.Description[..name_len]);

        let mut device: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) }
            .map_err(|e| HalError::Backend(format!("D3D12CreateDevice: {e}")))?;
        let device = device.ok_or(HalError::BackendUnavailable(BackendKind::D3D12))?;

        let queue: ID3D12CommandQueue = unsafe {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                Priority: D3D12_COMMAND_QUEUE_PRIORITY_NORMAL.0,
                Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .map_err(|e| HalError::Backend(format!("CreateCommandQueue: {e}")))?;

        let buffer_count = desc.buffer_count.clamp(2, 3);
        let width = desc.width.max(1);
        let height = desc.height.max(1);
        let sc1: IDXGISwapChain1 = unsafe {
            factory.CreateSwapChainForHwnd(
                &queue,
                HWND(window.raw_window as *mut _),
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: width,
                    Height: height,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Stereo: false.into(),
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: buffer_count,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
                    Flags: 0,
                },
                None,
                None,
            )
        }
        .map_err(|e| HalError::Backend(format!("CreateSwapChainForHwnd: {e}")))?;
        let swapchain: IDXGISwapChain3 = sc1
            .cast()
            .map_err(|e| HalError::Backend(format!("IDXGISwapChain3: {e}")))?;

        // Heaps: RTV, DSV, SRV (shader-visible, 2 slots: t0 albedo, t1 normal)
        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: buffer_count,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .map_err(|e| HalError::Backend(format!("RTV heap: {e}")))?;
        let rtv_stride =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) }
                as usize;

        let dsv_heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .map_err(|e| HalError::Backend(format!("DSV heap: {e}")))?;

        let srv_heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }
        .map_err(|e| HalError::Backend(format!("SRV heap: {e}")))?;
        let srv_stride = unsafe {
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
        } as usize;

        let depth_buffer = Self::create_depth_buffer(&device, &dsv_heap, width, height)?;

        // Root signature: param 0 = Root CBV (b0), param 1 = DescriptorTable (t0..t1), static sampler s0
        let srv_range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 2,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &srv_range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_ANISOTROPIC,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            MipLODBias: 0.0,
            MaxAnisotropy: 8,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK,
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        };
        let mut rs_blob: Option<ID3DBlob> = None;
        let mut rs_err: Option<ID3DBlob> = None;
        unsafe {
            D3D12SerializeRootSignature(
                &rs_desc,
                D3D_ROOT_SIGNATURE_VERSION_1,
                &mut rs_blob,
                Some(&mut rs_err),
            )
        }
        .map_err(|e| HalError::Backend(format!("SerializeRootSignature: {e}")))?;
        let rs_blob = rs_blob.unwrap();
        let rs_bytes = unsafe {
            std::slice::from_raw_parts(rs_blob.GetBufferPointer().cast::<u8>(), rs_blob.GetBufferSize())
        };
        let root_sig: ID3D12RootSignature =
            unsafe { device.CreateRootSignature(0, rs_bytes) }
                .map_err(|e| HalError::Backend(format!("CreateRootSignature: {e}")))?;

        // Compile HLSL VS + PS (column-major flag = 1 << 4 = 16 matches Vulkan SPIR-V 1:1!)
        let vs_blob = Self::compile_hlsl(PBR_HLSL, c"VSMain", c"vs_5_0")?;
        let ps_blob = Self::compile_hlsl(PBR_HLSL, c"PSMain", c"ps_5_0")?;

        let opaque_pso = Self::create_pso(&device, &root_sig, &vs_blob, &ps_blob, false)?;
        let blend_pso = Self::create_pso(&device, &root_sig, &vs_blob, &ps_blob, true)?;

        // Command allocators, list, fence, event
        let mut allocators = Vec::with_capacity(buffer_count as usize);
        for _ in 0..buffer_count {
            allocators.push(
                unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                    .map_err(|e| HalError::Backend(format!("CreateCommandAllocator: {e}")))?,
            );
        }
        let cmd_list: ID3D12GraphicsCommandList = unsafe {
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocators[0], None)
        }
        .map_err(|e| HalError::Backend(format!("CreateCommandList: {e}")))?;
        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map_err(|e| HalError::Backend(format!("CreateFence: {e}")))?;
        let event = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| HalError::Backend(format!("CreateEventW: {e}")))?;

        // Upload meshes (host-visible upload buffers for simplicity & zero extra copy)
        let mut meshes = Vec::with_capacity(scene.meshes.len());
        for m in &scene.meshes {
            let vb_bytes = (m.vertices.len() * size_of::<Vertex>()) as u64;
            let ib_bytes = (m.indices.len() * size_of::<u32>()) as u64;
            let vb = Self::create_upload_buf(&device, vb_bytes)?;
            let ib = Self::create_upload_buf(&device, ib_bytes)?;
            unsafe {
                let mut p: *mut c_void = std::ptr::null_mut();
                vb.Map(0, None, Some(&mut p)).unwrap();
                std::ptr::copy_nonoverlapping(m.vertices.as_ptr().cast::<u8>(), p.cast(), vb_bytes as usize);
                vb.Unmap(0, None);
                ib.Map(0, None, Some(&mut p)).unwrap();
                std::ptr::copy_nonoverlapping(m.indices.as_ptr().cast::<u8>(), p.cast(), ib_bytes as usize);
                ib.Unmap(0, None);
            }
            let vb_view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: unsafe { vb.GetGPUVirtualAddress() },
                SizeInBytes: vb_bytes as u32,
                StrideInBytes: size_of::<Vertex>() as u32,
            };
            let ib_view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: unsafe { ib.GetGPUVirtualAddress() },
                SizeInBytes: ib_bytes as u32,
                Format: DXGI_FORMAT_R32_UINT,
            };
            meshes.push(GpuMesh {
                _vb: vb,
                _ib: ib,
                vb_view,
                ib_view,
                index_count: m.indices.len() as u32,
            });
        }

        // Upload 9-mip Albedo + 9-mip Normal textures via CopyTextureRegion
        let (albedo_tex, stage_a) = Self::upload_mip_texture(
            &device,
            &cmd_list,
            &scene.albedo_mips,
            DXGI_FORMAT_R8G8B8A8_UNORM,
        )?;
        let (normal_tex, stage_n) = Self::upload_mip_texture(
            &device,
            &cmd_list,
            &scene.normal_mips,
            DXGI_FORMAT_R8G8B8A8_UNORM,
        )?;

        // Execute initial texture upload & wait
        unsafe {
            cmd_list.Close().map_err(|e| HalError::Backend(format!("Close upload: {e}")))?;
            let lists = [Some(cmd_list.cast::<ID3D12CommandList>().unwrap())];
            queue.ExecuteCommandLists(&lists);
            queue.Signal(&fence, 1).unwrap();
            if fence.GetCompletedValue() < 1 {
                fence.SetEventOnCompletion(1, event).unwrap();
                WaitForSingleObject(event, 5000);
            }
        }
        drop(stage_a);
        drop(stage_n);

        // Create SRVs for albedo (slot 0) and normal (slot 1)
        let srv_base = unsafe { srv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        for (slot, (tex, mips)) in [
            (&albedo_tex, scene.albedo_mips.len() as u32),
            (&normal_tex, scene.normal_mips.len() as u32),
        ]
        .into_iter()
        .enumerate()
        {
            let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: mips,
                        PlaneSlice: 0,
                        ResourceMinLODClamp: 0.0,
                    },
                },
            };
            unsafe {
                device.CreateShaderResourceView(
                    tex,
                    Some(&srv_desc),
                    D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: srv_base + slot * srv_stride,
                    },
                );
            }
        }

        // Persistent mapped constant buffer ring
        let cb_total = (buffer_count as usize * MAX_DRAWS_PER_FRAME * size_of::<DrawUniforms>()) as u64;
        let cb_buf = Self::create_upload_buf(&device, cb_total)?;
        let mut cb_raw: *mut c_void = std::ptr::null_mut();
        unsafe { cb_buf.Map(0, None, Some(&mut cb_raw)) }
            .map_err(|e| HalError::Backend(format!("Map CB: {e}")))?;
        let cb_gpu_base = unsafe { cb_buf.GetGPUVirtualAddress() };
        let upload_ms = t_up.elapsed().as_secs_f64() * 1000.0;

        let mut this = Self {
            adapter,
            device,
            queue,
            swapchain,
            rtv_heap,
            rtv_stride,
            dsv_heap,
            srv_heap,
            backbuffers: Vec::new(),
            depth_buffer,
            root_sig,
            opaque_pso,
            blend_pso,
            meshes,
            _albedo_tex: albedo_tex,
            _normal_tex: normal_tex,
            cb_buf,
            cb_ptr: cb_raw.cast(),
            cb_gpu_base,
            allocators,
            cmd_list,
            fence,
            fence_values: vec![0; buffer_count as usize],
            next_fence: 2,
            event,
            gpu_name,
            width,
            height,
            buffer_count,
            vsync: desc.vsync,
            frame_index: 0,
            upload_ms,
        };
        this.create_rtvs()?;
        Ok(this)
    }

    pub fn gpu_name(&self) -> &str {
        &self.gpu_name
    }

    pub fn query_memory_budget(&self) -> Result<MemoryBudgetInfo, HalError> {
        let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut non_local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        unsafe {
            self.adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local)
                .map_err(|e| HalError::Backend(format!("QueryVideoMemoryInfo: {e}")))?;
            self.adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut non_local)
                .map_err(|e| HalError::Backend(format!("QueryVideoMemoryInfo: {e}")))?;
        }
        Ok(MemoryBudgetInfo {
            local_budget_bytes: local.Budget,
            local_usage_bytes: local.CurrentUsage,
            shared_budget_bytes: non_local.Budget,
            shared_usage_bytes: non_local.CurrentUsage,
        })
    }

    fn compile_hlsl(
        src: &str,
        entry: &'static std::ffi::CStr,
        target: &'static std::ffi::CStr,
    ) -> Result<ID3DBlob, HalError> {
        let mut code: Option<ID3DBlob> = None;
        let mut errs: Option<ID3DBlob> = None;
        // D3DCOMPILE_PACK_MATRIX_COLUMN_MAJOR = 1 << 4 = 16
        let res = unsafe {
            D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                PCSTR::null(),
                None,
                None,
                PCSTR(entry.as_ptr().cast()),
                PCSTR(target.as_ptr().cast()),
                16,
                0,
                &mut code,
                Some(&mut errs),
            )
        };
        if let Err(e) = res {
            let msg = errs
                .map(|b| unsafe {
                    String::from_utf8_lossy(std::slice::from_raw_parts(
                        b.GetBufferPointer().cast::<u8>(),
                        b.GetBufferSize(),
                    ))
                    .into_owned()
                })
                .unwrap_or_else(|| e.to_string());
            return Err(HalError::Backend(format!("D3DCompile({entry:?}): {msg}")));
        }
        code.ok_or_else(|| HalError::Backend("D3DCompile returned null blob".to_string()))
    }

    fn create_pso(
        device: &ID3D12Device,
        root_sig: &ID3D12RootSignature,
        vs: &ID3DBlob,
        ps: &ID3DBlob,
        alpha_blend: bool,
    ) -> Result<ID3D12PipelineState, HalError> {
        let layout = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(c"POSITION".as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(c"NORMAL".as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 12,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(c"TEXCOORD".as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 24,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(c"TANGENT".as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];

        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: alpha_blend.into(),
            LogicOpEnable: false.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };

        let mut pso_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root_sig.clone())),
            VS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: unsafe { vs.GetBufferPointer() },
                BytecodeLength: unsafe { vs.GetBufferSize() },
            },
            PS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: unsafe { ps.GetBufferPointer() },
                BytecodeLength: unsafe { ps.GetBufferSize() },
            },
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: true.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
                ForcedSampleCount: 0,
                ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: if alpha_blend {
                    D3D12_DEPTH_WRITE_MASK_ZERO
                } else {
                    D3D12_DEPTH_WRITE_MASK_ALL
                },
                DepthFunc: D3D12_COMPARISON_FUNC_LESS,
                StencilEnable: false.into(),
                ..Default::default()
            },
            InputLayout: D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: layout.as_ptr(),
                NumElements: layout.len() as u32,
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            DSVFormat: DXGI_FORMAT_D32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        pso_desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;

        let pso = unsafe { device.CreateGraphicsPipelineState(&pso_desc) }
            .map_err(|e| HalError::Backend(format!("CreateGraphicsPipelineState: {e}")));
        unsafe { std::mem::ManuallyDrop::drop(&mut pso_desc.pRootSignature) };
        pso
    }

    fn create_upload_buf(device: &ID3D12Device, size: u64) -> Result<ID3D12Resource, HalError> {
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_UPLOAD,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: size.max(256),
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut res,
            )
        }
        .map_err(|e| HalError::Backend(format!("CreateUploadBuf: {e}")))?;
        Ok(res.unwrap())
    }

    fn create_depth_buffer(
        device: &ID3D12Device,
        dsv_heap: &ID3D12DescriptorHeap,
        width: u32,
        height: u32,
    ) -> Result<ID3D12Resource, HalError> {
        let clear = D3D12_CLEAR_VALUE {
            Format: DXGI_FORMAT_D32_FLOAT,
            Anonymous: D3D12_CLEAR_VALUE_0 {
                DepthStencil: D3D12_DEPTH_STENCIL_VALUE { Depth: 1.0, Stencil: 0 },
            },
        };
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: width as u64,
                    Height: height,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_D32_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_DEPTH_WRITE,
                Some(&clear),
                &mut res,
            )
        }
        .map_err(|e| HalError::Backend(format!("CreateDepthBuffer: {e}")))?;
        let depth = res.unwrap();
        let handle = unsafe { dsv_heap.GetCPUDescriptorHandleForHeapStart() };
        unsafe { device.CreateDepthStencilView(&depth, None, handle) };
        Ok(depth)
    }

    fn upload_mip_texture(
        device: &ID3D12Device,
        cmd: &ID3D12GraphicsCommandList,
        mips: &[RgbaImage],
        format: DXGI_FORMAT,
    ) -> Result<(ID3D12Resource, ID3D12Resource), HalError> {
        let w = mips[0].width;
        let h = mips[0].height;
        let mut tex: Option<ID3D12Resource> = None;
        unsafe {
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: w as u64,
                    Height: h,
                    DepthOrArraySize: 1,
                    MipLevels: mips.len() as u16,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut tex,
            )
        }
        .map_err(|e| HalError::Backend(format!("CreateTexture2D: {e}")))?;
        let tex = tex.unwrap();

        let mut total = 0u64;
        let mut layouts = Vec::with_capacity(mips.len());
        for m in mips {
            let pitch = ((m.width as u64 * 4) + 255) & !255;
            total = (total + 511) & !511;
            layouts.push((total, pitch));
            total += pitch * (m.height as u64);
        }

        let staging = Self::create_upload_buf(device, total)?;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        unsafe { staging.Map(0, None, Some(&mut ptr)) }.unwrap();
        for (i, m) in mips.iter().enumerate() {
            let (off, pitch) = layouts[i];
            for row in 0..m.height {
                let src = &m.pixels[(row * m.width) as usize..((row + 1) * m.width) as usize];
                unsafe {
                    let dst = ptr.cast::<u8>().add((off + (row as u64) * pitch) as usize);
                    std::ptr::copy_nonoverlapping(src.as_ptr().cast::<u8>(), dst, (m.width * 4) as usize);
                }
            }
        }
        unsafe { staging.Unmap(0, None) };

        for (i, m) in mips.iter().enumerate() {
            let (off, pitch) = layouts[i];
            let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(tex.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
            };
            let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(staging.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: off,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: m.width,
                            Height: m.height,
                            Depth: 1,
                            RowPitch: pitch as u32,
                        },
                    },
                },
            };
            unsafe {
                cmd.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
                let mut d = dst_loc;
                let mut s = src_loc;
                std::mem::ManuallyDrop::drop(&mut d.pResource);
                std::mem::ManuallyDrop::drop(&mut s.pResource);
            }
        }
        unsafe {
            Self::record_transition(
                cmd,
                &tex,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
        }
        Ok((tex, staging))
    }

    unsafe fn record_transition(
        cmd: &ID3D12GraphicsCommandList,
        resource: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) {
        let mut barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        unsafe {
            cmd.ResourceBarrier(std::slice::from_ref(&barrier));
            std::mem::ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
            std::mem::ManuallyDrop::drop(&mut barrier.Anonymous.Transition);
        }
    }

    fn create_rtvs(&mut self) -> Result<(), HalError> {
        self.backbuffers.clear();
        let base = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        for i in 0..self.buffer_count {
            let buf: ID3D12Resource = unsafe { self.swapchain.GetBuffer(i) }
                .map_err(|e| HalError::Backend(format!("GetBuffer({i}): {e}")))?;
            unsafe {
                self.device.CreateRenderTargetView(
                    &buf,
                    None,
                    D3D12_CPU_DESCRIPTOR_HANDLE {
                        ptr: base + (i as usize) * self.rtv_stride,
                    },
                );
            }
            self.backbuffers.push(buf);
        }
        Ok(())
    }

    fn wait_fence(&self, target: u64) -> Result<(), HalError> {
        if target == 0 {
            return Ok(());
        }
        if unsafe { self.fence.GetCompletedValue() } < target {
            unsafe {
                self.fence.SetEventOnCompletion(target, self.event).unwrap();
                WaitForSingleObject(self.event, 5000);
            }
        }
        Ok(())
    }

    pub fn wait_idle(&mut self) -> Result<(), HalError> {
        let sig = self.next_fence;
        self.next_fence += 1;
        unsafe { self.queue.Signal(&self.fence, sig).unwrap() };
        self.wait_fence(sig)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), HalError> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        self.wait_idle()?;
        self.backbuffers.clear();
        unsafe {
            self.swapchain
                .ResizeBuffers(
                    self.buffer_count,
                    w,
                    h,
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|e| HalError::Backend(format!("ResizeBuffers: {e}")))?;
        }
        self.width = w;
        self.height = h;
        self.depth_buffer = Self::create_depth_buffer(&self.device, &self.dsv_heap, w, h)?;
        self.fence_values.fill(0);
        self.create_rtvs()?;
        Ok(())
    }

    pub fn render_scene(
        &mut self,
        scene: &ParityScene,
        cam: &Camera,
        light_dir: [f32; 3],
        capture: bool,
    ) -> Result<(FramePresentReport, Option<RgbaImage>), HalError> {
        let t0 = Instant::now();
        let idx = unsafe { self.swapchain.GetCurrentBackBufferIndex() } as usize;
        self.wait_fence(self.fence_values[idx])?;

        let view = mat4_look_at_lh(cam.position, cam.target, cam.up);
        let proj = mat4_perspective_lh_zo(
            cam.fov_y_radians,
            (self.width as f32) / (self.height as f32),
            cam.near_z,
            cam.far_z,
        );
        let vp = mat4_mul(proj, view);

        let rtv_base = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: rtv_base + idx * self.rtv_stride,
        };
        let dsv = unsafe { self.dsv_heap.GetCPUDescriptorHandleForHeapStart() };

        // Optional readback buffer for parity capture
        let rb_pitch = ((self.width as u64 * 4) + 255) & !255;
        let rb_buf = if capture {
            let mut res: Option<ID3D12Resource> = None;
            unsafe {
                self.device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_READBACK,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: rb_pitch * (self.height as u64),
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_UNKNOWN,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut res,
                )
            }
            .map_err(|e| HalError::Backend(format!("ReadbackBuf: {e}")))?;
            res
        } else {
            None
        };

        unsafe {
            self.allocators[idx].Reset().unwrap();
            self.cmd_list.Reset(&self.allocators[idx], None).unwrap();

            Self::record_transition(
                &self.cmd_list,
                &self.backbuffers[idx],
                D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            );
            let clear = [0.09f32, 0.12, 0.18, 1.0];
            self.cmd_list.ClearRenderTargetView(rtv, &clear, None);
            self.cmd_list.ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, 1.0, 0, None);
            self.cmd_list.OMSetRenderTargets(1, Some(&rtv), false, Some(&dsv));
            self.cmd_list.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.width as f32,
                Height: self.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]);
            self.cmd_list.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            }]);

            self.cmd_list.SetGraphicsRootSignature(&self.root_sig);
            let heaps = [Some(self.srv_heap.clone())];
            self.cmd_list.SetDescriptorHeaps(&heaps);
            self.cmd_list.SetGraphicsRootDescriptorTable(
                1,
                self.srv_heap.GetGPUDescriptorHandleForHeapStart(),
            );
            self.cmd_list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

            // Draw opaque first, then transparent
            let mut draw_slot = 0usize;
            for pass_blend in [false, true] {
                self.cmd_list.SetPipelineState(if pass_blend {
                    &self.blend_pso
                } else {
                    &self.opaque_pso
                });
                for obj in &scene.objects {
                    if obj.alpha_blend != pass_blend || draw_slot >= MAX_DRAWS_PER_FRAME {
                        continue;
                    }
                    let model = mat4_trs_y(obj.position, obj.rotation_y, obj.scale);
                    let mvp = mat4_mul(vp, model);
                    let u = DrawUniforms {
                        mvp,
                        model,
                        cam_pos: [cam.position[0], cam.position[1], cam.position[2], 1.0],
                        light_dir: [light_dir[0], light_dir[1], light_dir[2], 0.0],
                        base_color: obj.base_color,
                        pbr_params: [
                            obj.metallic,
                            obj.roughness,
                            obj.base_color[3],
                            if obj.use_normal_map { 1.0 } else { 0.0 },
                        ],
                        _pad: [[0.0; 4]; 4],
                    };
                    let cb_off = (idx * MAX_DRAWS_PER_FRAME + draw_slot) * size_of::<DrawUniforms>();
                    std::ptr::copy_nonoverlapping(
                        (&raw const u).cast::<u8>(),
                        self.cb_ptr.add(cb_off),
                        size_of::<DrawUniforms>(),
                    );
                    self.cmd_list
                        .SetGraphicsRootConstantBufferView(0, self.cb_gpu_base + cb_off as u64);

                    let mesh = &self.meshes[obj.mesh_index];
                    self.cmd_list.IASetVertexBuffers(0, Some(&[mesh.vb_view]));
                    self.cmd_list.IASetIndexBuffer(Some(&mesh.ib_view));
                    self.cmd_list.DrawIndexedInstanced(mesh.index_count, 1, 0, 0, 0);
                    draw_slot += 1;
                }
            }

            if let Some(ref rb) = rb_buf {
                Self::record_transition(
                    &self.cmd_list,
                    &self.backbuffers[idx],
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                );
                let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::ManuallyDrop::new(Some(rb.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                                Width: self.width,
                                Height: self.height,
                                Depth: 1,
                                RowPitch: rb_pitch as u32,
                            },
                        },
                    },
                };
                let src_loc = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::ManuallyDrop::new(Some(self.backbuffers[idx].clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                self.cmd_list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
                let mut d = dst_loc;
                let mut s = src_loc;
                std::mem::ManuallyDrop::drop(&mut d.pResource);
                std::mem::ManuallyDrop::drop(&mut s.pResource);
                Self::record_transition(
                    &self.cmd_list,
                    &self.backbuffers[idx],
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_PRESENT,
                );
            } else {
                Self::record_transition(
                    &self.cmd_list,
                    &self.backbuffers[idx],
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                );
            }

            self.cmd_list.Close().unwrap();
            let lists = [Some(self.cmd_list.cast::<ID3D12CommandList>().unwrap())];
            self.queue.ExecuteCommandLists(&lists);
        }

        let hr = unsafe { self.swapchain.Present(if self.vsync { 1 } else { 0 }, DXGI_PRESENT(0)) };
        if hr.is_err() {
            return Err(HalError::Backend(format!("Present: {hr:?}")));
        }

        let sig = self.next_fence;
        self.next_fence += 1;
        unsafe { self.queue.Signal(&self.fence, sig).unwrap() };
        self.fence_values[idx] = sig;
        self.frame_index += 1;

        let captured = if let Some(rb) = rb_buf {
            self.wait_fence(sig)?;
            let mut img = RgbaImage::new(self.width, self.height);
            let mut ptr: *mut c_void = std::ptr::null_mut();
            unsafe { rb.Map(0, None, Some(&mut ptr)) }.unwrap();
            for row in 0..self.height {
                let src = unsafe {
                    std::slice::from_raw_parts(
                        ptr.cast::<u8>().add((row as u64 * rb_pitch) as usize),
                        (self.width * 4) as usize,
                    )
                };
                for x in 0..self.width {
                    let o = (x * 4) as usize;
                    img.pixels[(row * self.width + x) as usize] =
                        [src[o], src[o + 1], src[o + 2], 255];
                }
            }
            unsafe { rb.Unmap(0, None) };
            Some(img)
        } else {
            None
        };

        Ok((
            FramePresentReport {
                frame_index: self.frame_index,
                backend: BackendKind::D3D12,
                gpu_name: self.gpu_name.clone(),
                width: self.width,
                height: self.height,
                frame_time_ms: t0.elapsed().as_secs_f64() * 1000.0,
            },
            captured,
        ))
    }
}

impl Drop for D3D12Raster3D {
    fn drop(&mut self) {
        let _ = self.wait_idle();
        unsafe { self.cb_buf.Unmap(0, None) };
        self.backbuffers.clear();
        if !self.event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}
