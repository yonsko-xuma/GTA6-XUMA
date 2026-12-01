//! XUMA D3D12 Ray Tracing (DXR) Hardware Adapter (`xuma-backend-d3d12/src/dxr.rs`).
//!
//! Executes real hardware BLAS + TLAS construction and TLAS refit/updates on
//! `ID3D12Device5` / `ID3D12GraphicsCommandList4` and measures exact build/update timings
//! and VRAM consumption.

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::Interface;
use xuma_hal::{BackendKind, HalError, MemoryTier};

use crate::D3D12Device;

/// Measured hardware acceleration structure build & update benchmark result.
#[derive(Clone, Debug)]
pub struct HardwareBvhBench {
    pub backend: BackendKind,
    pub triangle_count: u32,
    pub instance_count: u32,
    pub blas_bytes: u64,
    pub tlas_bytes: u64,
    pub scratch_bytes: u64,
    pub bvh_build_ms: f64,
    pub bvh_update_ms: f64,
}

impl D3D12Device {
    fn create_as_buffer(
        device: &ID3D12Device5,
        size_bytes: u64,
        init_state: D3D12_RESOURCE_STATES,
    ) -> Result<ID3D12Resource, HalError> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 0,
            VisibleNodeMask: 0,
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: size_bytes.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        };
        let mut res: Option<ID3D12Resource> = None;
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                init_state,
                None,
                &mut res,
            )
        }
        .map_err(|_| HalError::OutOfMemory {
            requested: size_bytes,
            tier: MemoryTier::LocalVram,
        })?;
        res.ok_or(HalError::OutOfMemory {
            requested: size_bytes,
            tier: MemoryTier::LocalVram,
        })
    }

    /// Builds a real hardware DXR BLAS + TLAS from `vertices_xyz` (3 `f32` per vertex, 3 vertices per tri)
    /// and measures both full BLAS+TLAS build time and TLAS rebuild/update time.
    pub fn bench_dxr_bvh(
        &self,
        vertices_xyz: &[[f32; 3]],
        instance_count: u32,
        update_iterations: usize,
    ) -> Result<HardwareBvhBench, HalError> {
        let dev5: ID3D12Device5 = self
            .device
            .cast()
            .map_err(|e| HalError::Backend(format!("ID3D12Device5 cast: {e}")))?;

        let mut opt5 = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        let rt_tier = unsafe {
            dev5.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS5,
                (&raw mut opt5).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>() as u32,
            )
            .map_err(|e| HalError::Backend(format!("CheckFeatureSupport(OPTIONS5): {e}")))?;
            opt5.RaytracingTier.0
        };
        if rt_tier < D3D12_RAYTRACING_TIER_1_0.0 {
            return Err(HalError::Backend("DXR Tier 1.0+ not supported".to_string()));
        }

        let vb_bytes = (vertices_xyz.len() * size_of::<[f32; 3]>()) as u64;
        let vb = self.create_committed_buffer(vb_bytes, MemoryTier::HostStaging)?;
        unsafe {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            vb.Map(0, None, Some(&mut ptr))
                .map_err(|e| HalError::Backend(format!("Map VB: {e}")))?;
            std::ptr::copy_nonoverlapping(
                vertices_xyz.as_ptr().cast::<u8>(),
                ptr.cast::<u8>(),
                vb_bytes as usize,
            );
            vb.Unmap(0, None);
        }

        let geom = D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: 0,
                    IndexFormat: DXGI_FORMAT_UNKNOWN,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: 0,
                    VertexCount: vertices_xyz.len() as u32,
                    IndexBuffer: 0,
                    VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                        StartAddress: unsafe { vb.GetGPUVirtualAddress() },
                        StrideInBytes: 12,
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

        let blas_buf = Self::create_as_buffer(
            &dev5,
            blas_info.ResultDataMaxSizeInBytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;

        let inst_count = instance_count.max(1);
        let inst_bytes = (inst_count as u64) * (size_of::<D3D12_RAYTRACING_INSTANCE_DESC>() as u64);
        let inst_buf = self.create_committed_buffer(inst_bytes, MemoryTier::HostStaging)?;
        let blas_va = unsafe { blas_buf.GetGPUVirtualAddress() };
        unsafe {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            inst_buf
                .Map(0, None, Some(&mut ptr))
                .map_err(|e| HalError::Backend(format!("Map instances: {e}")))?;
            let slice = std::slice::from_raw_parts_mut(
                ptr.cast::<D3D12_RAYTRACING_INSTANCE_DESC>(),
                inst_count as usize,
            );
            for (i, d) in slice.iter_mut().enumerate() {
                *d = D3D12_RAYTRACING_INSTANCE_DESC {
                    Transform: [
                        1.0, 0.0, 0.0, (i as f32) * 2.0,
                        0.0, 1.0, 0.0, 0.0,
                        0.0, 0.0, 1.0, 0.0,
                    ],
                    _bitfield1: (i as u32 & 0x00FF_FFFF) | (0xFF << 24),
                    _bitfield2: 0,
                    AccelerationStructure: blas_va,
                };
            }
            inst_buf.Unmap(0, None);
        }

        let tlas_inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE
                | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: inst_count,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
                InstanceDescs: unsafe { inst_buf.GetGPUVirtualAddress() },
            },
        };

        let mut tlas_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        unsafe { dev5.GetRaytracingAccelerationStructurePrebuildInfo(&tlas_inputs, &mut tlas_info) };

        let tlas_buf = Self::create_as_buffer(
            &dev5,
            tlas_info.ResultDataMaxSizeInBytes,
            D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        )?;
        let scratch_bytes = blas_info
            .ScratchDataSizeInBytes
            .max(tlas_info.ScratchDataSizeInBytes)
            .max(tlas_info.UpdateScratchDataSizeInBytes);
        let scratch_buf =
            Self::create_as_buffer(&dev5, scratch_bytes, D3D12_RESOURCE_STATE_COMMON)?;

        let alloc: ID3D12CommandAllocator = unsafe {
            dev5.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
        }
        .map_err(|e| HalError::Backend(format!("CreateCommandAllocator: {e}")))?;
        let list: ID3D12GraphicsCommandList4 = unsafe {
            dev5.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
        }
        .map_err(|e| HalError::Backend(format!("CreateCommandList4: {e}")))?;
        let fence: ID3D12Fence = unsafe { dev5.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map_err(|e| HalError::Backend(format!("CreateFence: {e}")))?;

        let blas_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: blas_va,
            Inputs: blas_inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: unsafe { scratch_buf.GetGPUVirtualAddress() },
        };
        let tlas_va = unsafe { tlas_buf.GetGPUVirtualAddress() };
        let tlas_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: tlas_va,
            Inputs: tlas_inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: unsafe { scratch_buf.GetGPUVirtualAddress() },
        };

        // 1. Measure full BLAS + TLAS build
        let t0 = Instant::now();
        unsafe {
            list.BuildRaytracingAccelerationStructure(&blas_desc, None);
            let uav_barrier = D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                        pResource: std::mem::ManuallyDrop::new(Some(blas_buf.clone())),
                    }),
                },
            };
            list.ResourceBarrier(&[uav_barrier]);
            list.BuildRaytracingAccelerationStructure(&tlas_desc, None);
            list.Close()
                .map_err(|e| HalError::Backend(format!("Close: {e}")))?;
            let cmd_lists = [Some(list.cast::<ID3D12CommandList>().unwrap())];
            self.direct_queue.ExecuteCommandLists(&cmd_lists);
            self.direct_queue
                .Signal(&fence, 1)
                .map_err(|e| HalError::Backend(format!("Signal: {e}")))?;
            if fence.GetCompletedValue() < 1 {
                fence
                    .SetEventOnCompletion(1, self.event)
                    .map_err(|e| HalError::Backend(format!("SetEventOnCompletion: {e}")))?;
                WaitForSingleObject(self.event, 5000);
            }
        }
        let bvh_build_ms = t0.elapsed().as_secs_f64() * 1000.0;

        // 2. Measure TLAS update/refit iterations
        let iters = update_iterations.max(4);
        let mut tlas_update_inputs = tlas_inputs;
        tlas_update_inputs.Flags |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
        let tlas_update_desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: tlas_va,
            Inputs: tlas_update_inputs,
            SourceAccelerationStructureData: tlas_va,
            ScratchAccelerationStructureData: unsafe { scratch_buf.GetGPUVirtualAddress() },
        };

        let t_upd = Instant::now();
        for i in 0..iters {
            let fval = (i + 2) as u64;
            unsafe {
                alloc.Reset().map_err(|e| HalError::Backend(format!("Reset: {e}")))?;
                list.Reset(&alloc, None)
                    .map_err(|e| HalError::Backend(format!("Reset list: {e}")))?;
                list.BuildRaytracingAccelerationStructure(&tlas_update_desc, None);
                list.Close()
                    .map_err(|e| HalError::Backend(format!("Close: {e}")))?;
                let cmd_lists = [Some(list.cast::<ID3D12CommandList>().unwrap())];
                self.direct_queue.ExecuteCommandLists(&cmd_lists);
                self.direct_queue
                    .Signal(&fence, fval)
                    .map_err(|e| HalError::Backend(format!("Signal: {e}")))?;
                if fence.GetCompletedValue() < fval {
                    fence
                        .SetEventOnCompletion(fval, self.event)
                        .map_err(|e| HalError::Backend(format!("SetEventOnCompletion: {e}")))?;
                    WaitForSingleObject(self.event, 5000);
                }
            }
        }
        let bvh_update_ms = (t_upd.elapsed().as_secs_f64() * 1000.0) / (iters as f64);

        Ok(HardwareBvhBench {
            backend: BackendKind::D3D12,
            triangle_count: (vertices_xyz.len() / 3) as u32,
            instance_count: inst_count,
            blas_bytes: blas_info.ResultDataMaxSizeInBytes,
            tlas_bytes: tlas_info.ResultDataMaxSizeInBytes,
            scratch_bytes,
            bvh_build_ms,
            bvh_update_ms,
        })
    }
}
