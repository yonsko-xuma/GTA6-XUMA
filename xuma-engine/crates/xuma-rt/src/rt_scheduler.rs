//! XUMA RT Scheduler — orders BLAS builds, TLAS refits, UAV/AS barriers, RT dispatches, and Denoiser passes.

use xuma_hal::QueueKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtPassKind {
    BuildBlas,
    UpdateTlas,
    BarrierAsToRead,
    TraceShadows,
    TraceReflections,
    DenoiseAtrous,
}

#[derive(Clone, Copy, Debug)]
pub struct ScheduledPass {
    pub pass: RtPassKind,
    pub queue: QueueKind,
}

#[derive(Default)]
pub struct RtSchedule {
    pub passes: Vec<ScheduledPass>,
}

impl RtSchedule {
    pub fn build_frame(
        has_new_blas: bool,
        enable_shadows: bool,
        enable_reflections: bool,
        enable_denoiser: bool,
        async_compute_available: bool,
    ) -> Self {
        let rt_queue = if async_compute_available {
            QueueKind::Compute
        } else {
            QueueKind::Graphics
        };
        let mut passes = Vec::new();
        if has_new_blas {
            passes.push(ScheduledPass {
                pass: RtPassKind::BuildBlas,
                queue: rt_queue,
            });
        }
        passes.push(ScheduledPass {
            pass: RtPassKind::UpdateTlas,
            queue: rt_queue,
        });
        passes.push(ScheduledPass {
            pass: RtPassKind::BarrierAsToRead,
            queue: rt_queue,
        });
        if enable_shadows {
            passes.push(ScheduledPass {
                pass: RtPassKind::TraceShadows,
                queue: rt_queue,
            });
        }
        if enable_reflections {
            passes.push(ScheduledPass {
                pass: RtPassKind::TraceReflections,
                queue: rt_queue,
            });
        }
        if enable_denoiser && (enable_shadows || enable_reflections) {
            passes.push(ScheduledPass {
                pass: RtPassKind::DenoiseAtrous,
                queue: rt_queue,
            });
        }
        Self { passes }
    }
}
