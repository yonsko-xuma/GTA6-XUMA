//! XUMA DirectX 12 Hardware Ray Tracing Visual Renderer (`xuma-backend-d3d12/src/dxr_render.rs`).
//!
//! Executes REAL GPU DXR 1.1 Inline Raytracing (`RayQuery<RAY_FLAG_FORCE_OPAQUE>`) on RT Cores:
//! - Hardware BLAS build (`ID3D12GraphicsCommandList4::BuildRaytracingAccelerationStructure`)
//! - Hardware TLAS build (`ALLOW_UPDATE | PREFER_FAST_TRACE`)
//! - Hardware TLAS refit (`PERFORM_UPDATE`)
//! - Hardware RT Compute Dispatch (`cs_6_5` DXIL) computing primary hits, soft RT shadows,
//!   RT reflections, and G-Buffer (normal + depth) for the XUMA À-Trous Denoiser.

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::Interface;
use xuma_hal::{BackendKind, Camera, HalError, MemoryTier};
use xuma_rt::{
    DenoiseParams, GBufferPixel, GpuRtTri, RtParams, RtSceneGeometry, RtVisualOutput,
    XUMA_RT_D3D12_DXIL, XUMA_RT_DENOISE_D3D12_DXIL,
};

use crate::D3D12Device;

impl D3D12Device {
    fn create_default_uav_buf(
        dev5: &ID3D12Device5,
        size_bytes: u64,
        init_state: D3D12_RESOURCE_STATES,
    ) -> Result<ID3D12Resource, HalError> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size_bytes.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            dev5.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, init_state, None, &mut res)
        }
        .map_err(|e| HalError::Backend(format!("CreateCommittedResource(UAV): {e}")))?;
        res.ok_or_else(|| HalError::OutOfMemory {
            requested: size_bytes,
            tier: MemoryTier::LocalVram,
        })
    }

    fn create_readback_buf(dev5: &ID3D12Device5, size_bytes: u64) -> Result<ID3D12Resource, HalError> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size_bytes.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            dev5.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut res,
            )
        }
        .map_err(|e| HalError::Backend(format!("CreateCommittedResource(Readback): {e}")))?;
        res.ok_or_else(|| HalError::OutOfMemory {
            requested: size_bytes,
            tier: MemoryTier::HostStaging,
        })
    }

    fn upload_bytes(&self, data: &[u8]) -> Result<ID3D12Resource, HalError> {
        let size = (data.len() as u64).max(256);
        let buf = self.create_committed_buffer(size, MemoryTier::HostStaging)?;
        unsafe {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            buf.Map(0, None, Some(&mut ptr))
                .map_err(|e| HalError::Backend(format!("Map upload: {e}")))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
            buf.Unmap(0, None);
        }
        Ok(buf)
    }

    unsafe fn uav_barrier_all(cl: &ID3D12GraphicsCommandList4) {
        let mut b = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        unsafe {
            cl.ResourceBarrier(std::slice::from_ref(&b));
            std::mem::ManuallyDrop::drop(&mut (*b.Anonymous.UAV).pResource);
            std::mem::ManuallyDrop::drop(&mut b.Anonymous.UAV);
        }
    }

    unsafe fn transition_buf(
        cl: &ID3D12GraphicsCommandList4,
        res: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) {
        let mut b = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(res.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        };
        unsafe {
            cl.ResourceBarrier(std::slice::from_ref(&b));
            std::mem::ManuallyDrop::drop(&mut (*b.Anonymous.Transition).pResource);
            std::mem::ManuallyDrop::drop(&mut b.Anonymous.Transition);
        }
    }

    /// Executes real hardware DXR 1.1 Ray Tracing (BLAS + TLAS + TLAS Refit + RayQuery Shadows & Reflections).
    pub fn render_dxr_scene(
        &self,
        scene: &RtSceneGeometry,
        cam: &Camera,
        light_dir: [f32; 3],
        width: u32,
        height: u32,
        spp: u32,
        shadow_softness: f32,
        frame_seed: u32,
    ) -> Result<RtVisualOutput, HalError> {
        let dev5: ID3D12Device5 = self
            .device
            .cast()
            .map_err(|e| HalError::Backend(format!("ID3D12Device5 cast: {e}")))?;

        let mut opt5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        unsafe {
            dev5.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS5,
                (&raw mut opt5).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>() as u32,
            )
            .map_err(|e| HalError::Backend(format!("OPTIONS5: {e}")))?;
        }
        if opt5.RaytracingTier.0 < D3D12_RAYTRACING_TIER_1_1.0 {
            return Err(HalError::Backend(
                "DXR Tier 1.1 (RayQuery) not supported by adapter".into(),
            ));
        }

        // Upload vertex buffer for BLAS & triangle metadata buffer
        let vb_bytes = unsafe {
            std::slice::from_raw_parts(
                scene.blas_vertices.as_ptr().cast::<u8>(),
                scene.blas_vertices.len() * size_of::<[f32; 3]>(),
            )
        };
        let vb = self.upload_bytes(vb_bytes)?;

        let tri_bytes = unsafe {
            std::slice::from_raw_parts(
                scene.triangles.as_ptr().cast::<u8>(),
                scene.triangles.len() * size_of::<GpuRtTri>(),
            )
        };
        let tri_buf = self.upload_bytes(tri_bytes)?;

        let params = RtParams::from_camera(
            cam,
            light_dir,
            width,
            height,
            spp,
            shadow_softness,
            frame_seed,
            scene.triangles.len() as u32,
        );
        let cb_bytes = unsafe {
            std::slice::from_raw_parts((&raw const params).cast::<u8>(), size_of::<RtParams>())
        };
        let cb_buf = self.upload_bytes(cb_bytes)?;

        // 1. BLAS prebuild
        let geom = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: 0,
                    IndexFormat: DXGI_FORMAT_UNKNOWN,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 0,
                    VertexCount: scene.blas_vertices.len() as u32,
                    IndexBuffer: 0,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: unsafe { vb.GetGPUVirtualAddress() },
                        StrideInBytes: size_of::<[f32; 3]>() as u64,
                    },
                },
            },
        };
        let blas_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                pGeometryDescs: &geom,
            },
        };
        let mut blas_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        unsafe { dev5.GetRaytracingAccelerationStructurePrebuildInfo(&blas_inputs, &mut blas_info) };

        let blas_buf = Self::create_default_uav_buf(
            &dev5,
            blas_info.ResultDataMaxSizeInBytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;

        // 2. TLAS instance + prebuild
        let inst = D3D12_RAYTRACING_INSTANCE_DESC {
            Transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            _bitfield1: 0xFF << 24, // InstanceMask = 0xFF, InstanceID = 0
            _bitfield2: 0,
            AccelerationStructure: unsafe { blas_buf.GetGPUVirtualAddress() },
        };
        let inst_bytes = unsafe {
            std::slice::from_raw_parts(
                (&raw const inst).cast::<u8>(),
                size_of::<D3D12_RAYTRACING_INSTANCE_DESC>(),
            )
        };
        let inst_buf = self.upload_bytes(inst_bytes)?;

        let tlas_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE
                | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: 1,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: unsafe { inst_buf.GetGPUVirtualAddress() },
            },
        };
        let mut tlas_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        unsafe { dev5.GetRaytracingAccelerationStructurePrebuildInfo(&tlas_inputs, &mut tlas_info) };

        let tlas_buf = Self::create_default_uav_buf(
            &dev5,
            tlas_info.ResultDataMaxSizeInBytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch_size = blas_info
            .ScratchDataSizeInBytes
            .max(tlas_info.ScratchDataSizeInBytes)
            .max(tlas_info.UpdateScratchDataSizeInBytes)
            .max(256);
        let scratch_buf =
            Self::create_default_uav_buf(&dev5, scratch_size, D3D12_RESOURCE_STATE_COMMON)?;

        // 3. Output UAV buffers + GPU Denoiser ping-pong buffers + readback buffers
        let pixel_count = (width as u64) * (height as u64);
        let out_bytes = pixel_count * 16; // float4 per pixel
        let out_rad = Self::create_default_uav_buf(&dev5, out_bytes, D3D12_RESOURCE_STATE_COMMON)?;
        let out_gbuf = Self::create_default_uav_buf(&dev5, out_bytes, D3D12_RESOURCE_STATE_COMMON)?;
        let den_tmp = Self::create_default_uav_buf(&dev5, out_bytes, D3D12_RESOURCE_STATE_COMMON)?;
        let den_out = Self::create_default_uav_buf(&dev5, out_bytes, D3D12_RESOURCE_STATE_COMMON)?;
        let rb_rad = Self::create_readback_buf(&dev5, out_bytes)?;
        let rb_den = Self::create_readback_buf(&dev5, out_bytes)?;
        let rb_gbuf = Self::create_readback_buf(&dev5, out_bytes)?;

        // Denoiser CBs (step=1 and step=2)
        let d_cb0_val = DenoiseParams {
            width,
            height,
            step_size: 1,
            sigma_color_sq: 0.14 * 0.14,
            sigma_normal: 64.0,
            sigma_depth: 0.25,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad_tail: [0; 56],
        };
        let d_cb1_val = DenoiseParams { step_size: 2, ..d_cb0_val };
        let d_cb0 = self.upload_bytes(unsafe {
            std::slice::from_raw_parts((&raw const d_cb0_val).cast::<u8>(), size_of::<DenoiseParams>())
        })?;
        let d_cb1 = self.upload_bytes(unsafe {
            std::slice::from_raw_parts((&raw const d_cb1_val).cast::<u8>(), size_of::<DenoiseParams>())
        })?;

        // 4. Root Signature: param 0 = Root CBV (b0), param 1 = Descriptor Table (t0, t1, u0, u1)
        let ranges = [
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 2,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 0,
            },
            D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
                NumDescriptors: 2,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: 2,
            },
        ];
        let root_params = [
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
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: root_params.len() as u32,
            pParameters: root_params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let mut rs_blob = None;
        let mut err_blob = None;
        unsafe {
            D3D12SerializeRootSignature(
                &rs_desc,
                D3D_ROOT_SIGNATURE_VERSION_1,
                &mut rs_blob,
                Some(&mut err_blob),
            )
        }
        .map_err(|e| HalError::Backend(format!("SerializeRootSig(DXR): {e}")))?;
        let rs_blob = rs_blob.unwrap();
        let root_sig: ID3D12RootSignature = unsafe {
            dev5.CreateRootSignature(
                0,
                std::slice::from_raw_parts(rs_blob.GetBufferPointer().cast(), rs_blob.GetBufferSize()),
            )
        }
        .map_err(|e| HalError::Backend(format!("CreateRootSig(DXR): {e}")))?;

        // 5. Compute PSOs: DXR 1.1 RayQuery + GPU Compute À-Trous Denoiser
        let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root_sig.clone())),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: XUMA_RT_D3D12_DXIL.as_ptr().cast(),
                BytecodeLength: XUMA_RT_D3D12_DXIL.len(),
            },
            ..Default::default()
        };
        let pso: ID3D12PipelineState = unsafe { dev5.CreateComputePipelineState(&pso_desc) }
            .map_err(|e| HalError::Backend(format!("CreateComputePSO(DXR): {e}")))?;
        let mut pso_desc = pso_desc;
        unsafe { std::mem::ManuallyDrop::drop(&mut pso_desc.pRootSignature) };

        let den_pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::ManuallyDrop::new(Some(root_sig.clone())),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: XUMA_RT_DENOISE_D3D12_DXIL.as_ptr().cast(),
                BytecodeLength: XUMA_RT_DENOISE_D3D12_DXIL.len(),
            },
            ..Default::default()
        };
        let den_pso: ID3D12PipelineState = unsafe { dev5.CreateComputePipelineState(&den_pso_desc) }
            .map_err(|e| HalError::Backend(format!("CreateComputePSO(Denoise): {e}")))?;
        let mut den_pso_desc = den_pso_desc;
        unsafe { std::mem::ManuallyDrop::drop(&mut den_pso_desc.pRootSignature) };

        // 6. Shader-visible CBV_SRV_UAV descriptor heap (12 slots = 3 tables of 4: RT, Denoise0, Denoise1)
        let heap: ID3D12DescriptorHeap = unsafe {
            dev5.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 12,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }
        .map_err(|e| HalError::Backend(format!("CreateDescriptorHeap(DXR): {e}")))?;
        let stride = unsafe {
            dev5.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
        } as usize;
        let cpu_base = unsafe { heap.GetCPUDescriptorHandleForHeapStart() }.ptr;
        let gpu_base = unsafe { heap.GetGPUDescriptorHandleForHeapStart() }.ptr;

        unsafe {
            // Slot 0: TLAS SRV
            let tlas_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV {
                        Location: tlas_buf.GetGPUVirtualAddress(),
                    },
                },
            };
            dev5.CreateShaderResourceView(None, Some(&tlas_srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base });

            // Slot 1: StructuredBuffer<GpuRtTri>
            let tri_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: 0,
                        NumElements: scene.triangles.len() as u32,
                        StructureByteStride: size_of::<GpuRtTri>() as u32,
                        Flags: D3D12_BUFFER_SRV_FLAG_NONE,
                    },
                },
            };
            dev5.CreateShaderResourceView(
                &tri_buf,
                Some(&tri_srv),
                D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride },
            );

            // Slot 2: RWStructuredBuffer<float4> out_radiance
            let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: 0,
                        NumElements: pixel_count as u32,
                        StructureByteStride: 16,
                        CounterOffsetInBytes: 0,
                        Flags: D3D12_BUFFER_UAV_FLAG_NONE,
                    },
                },
            };
            dev5.CreateUnorderedAccessView(
                &out_rad,
                None,
                Some(&uav_desc),
                D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 2 },
            );
            // Slot 3: RWStructuredBuffer<float4> out_gbuf
            dev5.CreateUnorderedAccessView(
                &out_gbuf,
                None,
                Some(&uav_desc),
                D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 3 },
            );

            // Table 1 (slots 4..7): Denoise Pass 0 (t0=out_rad, t1=out_gbuf, u0=den_tmp)
            let f4_srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_UNKNOWN,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: 0,
                        NumElements: pixel_count as u32,
                        StructureByteStride: 16,
                        Flags: D3D12_BUFFER_SRV_FLAG_NONE,
                    },
                },
            };
            dev5.CreateShaderResourceView(&out_rad, Some(&f4_srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 4 });
            dev5.CreateShaderResourceView(&out_gbuf, Some(&f4_srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 5 });
            dev5.CreateUnorderedAccessView(&den_tmp, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 6 });

            // Table 2 (slots 8..11): Denoise Pass 1 (t0=den_tmp, t1=out_gbuf, u0=den_out)
            dev5.CreateShaderResourceView(&den_tmp, Some(&f4_srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 8 });
            dev5.CreateShaderResourceView(&out_gbuf, Some(&f4_srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 9 });
            dev5.CreateUnorderedAccessView(&den_out, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu_base + stride * 10 });
        }

        // 7. Command queue + allocator + list + fence
        let queue: ID3D12CommandQueue = unsafe {
            dev5.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
        }
        .map_err(|e| HalError::Backend(format!("CreateQueue(DXR): {e}")))?;
        let alloc: ID3D12CommandAllocator =
            unsafe { dev5.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                .map_err(|e| HalError::Backend(format!("CreateAlloc(DXR): {e}")))?;
        let cl: ID3D12GraphicsCommandList4 = unsafe {
            dev5.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
        }
        .map_err(|e| HalError::Backend(format!("CreateCmdList4(DXR): {e}")))?;
        unsafe { cl.Close().unwrap() };

        let fence: ID3D12Fence = unsafe { dev5.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map_err(|e| HalError::Backend(format!("CreateFence(DXR): {e}")))?;
        let mut fval = 0u64;
        let mut submit_and_wait = |cl: &ID3D12GraphicsCommandList4| -> Result<f64, HalError> {
            fval += 1;
            let t0 = Instant::now();
            unsafe {
                let lists = [Some(cl.cast::<ID3D12CommandList>().unwrap())];
                queue.ExecuteCommandLists(&lists);
                queue.Signal(&fence, fval).unwrap();
                if fence.GetCompletedValue() < fval {
                    fence.SetEventOnCompletion(fval, self.event).unwrap();
                    WaitForSingleObject(self.event, 10_000);
                }
            }
            Ok(t0.elapsed().as_secs_f64() * 1000.0)
        };

        // Pass A: Build BLAS
        unsafe {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, None).unwrap();
            let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: blas_buf.GetGPUVirtualAddress(),
                Inputs: blas_inputs,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch_buf.GetGPUVirtualAddress(),
            };
            cl.BuildRaytracingAccelerationStructure(&desc, None);
            Self::uav_barrier_all(&cl);
            cl.Close().unwrap();
        }
        let blas_build_ms = submit_and_wait(&cl)?;

        // Pass B: Build TLAS
        unsafe {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, None).unwrap();
            let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: tlas_buf.GetGPUVirtualAddress(),
                Inputs: tlas_inputs,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: scratch_buf.GetGPUVirtualAddress(),
            };
            cl.BuildRaytracingAccelerationStructure(&desc, None);
            Self::uav_barrier_all(&cl);
            cl.Close().unwrap();
        }
        let tlas_build_ms = submit_and_wait(&cl)?;

        // Pass C: Refit TLAS (PERFORM_UPDATE)
        let mut refit_inputs = tlas_inputs;
        refit_inputs.Flags |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
        unsafe {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, None).unwrap();
            let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: tlas_buf.GetGPUVirtualAddress(),
                Inputs: refit_inputs,
                SourceAccelerationStructureData: tlas_buf.GetGPUVirtualAddress(),
                ScratchAccelerationStructureData: scratch_buf.GetGPUVirtualAddress(),
            };
            cl.BuildRaytracingAccelerationStructure(&desc, None);
            Self::uav_barrier_all(&cl);
            cl.Close().unwrap();
        }
        let tlas_refit_ms = submit_and_wait(&cl)?;

        // Pass D: Dispatch Hardware DXR 1.1 RayQuery Compute Shader
        unsafe {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, &pso).unwrap();
            cl.SetComputeRootSignature(&root_sig);
            let heaps = [Some(heap.clone())];
            cl.SetDescriptorHeaps(&heaps);
            cl.SetComputeRootConstantBufferView(0, cb_buf.GetGPUVirtualAddress());
            cl.SetComputeRootDescriptorTable(1, heap.GetGPUDescriptorHandleForHeapStart());
            cl.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            Self::uav_barrier_all(&cl);
            cl.Close().unwrap();
        }
        let rt_dispatch_ms = submit_and_wait(&cl)?;

        // Pass D2: GPU Compute À-Trous Denoiser (2 ping-pong passes in < 1 ms!)
        unsafe {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, &den_pso).unwrap();
            cl.SetComputeRootSignature(&root_sig);
            let heaps = [Some(heap.clone())];
            cl.SetDescriptorHeaps(&heaps);

            // Step 1: out_rad -> den_tmp
            Self::transition_buf(&cl, &out_rad, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            Self::transition_buf(&cl, &out_gbuf, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            cl.SetComputeRootConstantBufferView(0, d_cb0.GetGPUVirtualAddress());
            cl.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base + (stride * 4) as u64 });
            cl.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);

            // Step 2: den_tmp -> den_out
            Self::transition_buf(&cl, &den_tmp, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
            cl.SetComputeRootConstantBufferView(0, d_cb1.GetGPUVirtualAddress());
            cl.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu_base + (stride * 8) as u64 });
            cl.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            Self::uav_barrier_all(&cl);
            cl.Close().unwrap();
        }
        let gpu_denoise_ms = submit_and_wait(&cl)?;

        // Pass E: Readback raw radiance + GPU-denoised radiance + G-Buffer
        unsafe {
            alloc.Reset().unwrap();
            cl.Reset(&alloc, None).unwrap();
            Self::transition_buf(&cl, &out_rad, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_SOURCE);
            Self::transition_buf(&cl, &den_out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            Self::transition_buf(&cl, &out_gbuf, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COPY_SOURCE);
            cl.CopyResource(&rb_rad, &out_rad);
            cl.CopyResource(&rb_den, &den_out);
            cl.CopyResource(&rb_gbuf, &out_gbuf);
            cl.Close().unwrap();
        }
        let _ = submit_and_wait(&cl)?;

        let mut radiance = vec![[0.0f32; 3]; pixel_count as usize];
        let mut denoised_radiance = vec![[0.0f32; 3]; pixel_count as usize];
        let mut gbuf = vec![GBufferPixel { normal: [0.0; 3], depth: 100.0 }; pixel_count as usize];
        unsafe {
            let mut p_rad: *mut c_void = std::ptr::null_mut();
            rb_rad.Map(0, None, Some(&mut p_rad)).unwrap();
            let raw_rad = std::slice::from_raw_parts(p_rad.cast::<[f32; 4]>(), pixel_count as usize);
            for (dst, src) in radiance.iter_mut().zip(raw_rad.iter()) {
                *dst = [src[0], src[1], src[2]];
            }
            rb_rad.Unmap(0, None);

            let mut p_den: *mut c_void = std::ptr::null_mut();
            rb_den.Map(0, None, Some(&mut p_den)).unwrap();
            let raw_den = std::slice::from_raw_parts(p_den.cast::<[f32; 4]>(), pixel_count as usize);
            for (dst, src) in denoised_radiance.iter_mut().zip(raw_den.iter()) {
                *dst = [src[0], src[1], src[2]];
            }
            rb_den.Unmap(0, None);

            let mut p_gb: *mut c_void = std::ptr::null_mut();
            rb_gbuf.Map(0, None, Some(&mut p_gb)).unwrap();
            let raw_gb = std::slice::from_raw_parts(p_gb.cast::<[f32; 4]>(), pixel_count as usize);
            for (dst, src) in gbuf.iter_mut().zip(raw_gb.iter()) {
                *dst = GBufferPixel {
                    normal: [src[0], src[1], src[2]],
                    depth: src[3],
                };
            }
            rb_gbuf.Unmap(0, None);
        }

        Ok(RtVisualOutput {
            backend: BackendKind::D3D12,
            gpu_name: self.adapter_name.clone(),
            width,
            height,
            spp,
            triangle_count: scene.triangles.len() as u32,
            blas_bytes: blas_info.ResultDataMaxSizeInBytes,
            tlas_bytes: tlas_info.ResultDataMaxSizeInBytes,
            scratch_bytes: scratch_size,
            blas_build_ms,
            tlas_build_ms,
            tlas_refit_ms,
            rt_dispatch_ms,
            gpu_denoise_ms,
            radiance,
            denoised_radiance,
            gbuf,
        })
    }
}
