//! 与一个线性 HDR film 顺序使用的自动测光。直方图可随尺寸增长，曝光历史跨尺寸保留。
use crate::{
    Error, Result,
    compute::create_pipeline,
    gpu::{Buffer, Gpu},
};
use ash::vk;
use drt::{
    PrimeDrtParameters, PrimeDrtSettings,
    exposure::{self, Timeline},
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub(crate) struct Push {
    prime: [f32; 8],
    frame: [u32; 8],
    histogram: u64,
    state: u64,
}
pub(crate) const PUSH_SIZE: u32 = size_of::<Push>() as u32;
const _: () = assert!(PUSH_SIZE == 80);

pub(crate) struct Meter {
    state: Buffer,
    histogram: Option<Buffer>,
    origin: Instant,
    pub(crate) timeline: Timeline,
    pub(crate) prime: PrimeDrtParameters,
    pub(crate) frozen: bool,
}
impl Meter {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        let prime = PrimeDrtSettings::DEFAULT
            .prepare(1.)
            .expect("valid SDR calibration");
        let mut timeline = Timeline::default();
        timeline.set_auto_exposure_strength(exposure::DEFAULT_AUTO_EXPOSURE_STRENGTH)?;
        let state = Buffer::resident(gpu, 16, vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS)?;
        Ok(Self {
            state,
            histogram: None,
            origin: Instant::now(),
            timeline,
            prime,
            frozen: false,
        })
    }
    // 宿主已等待前帧 fence。录制失败后 pending 时间可覆盖，提交成功才推进历史。
    pub(crate) fn prepare(
        &mut self,
        gpu: &Gpu,
        extent: vk::Extent2D,
        linear709: bool,
        now: Option<Duration>,
    ) -> Result<Push> {
        let size = [extent.width, extent.height];
        let frame = self.timeline.prepare(
            size,
            linear709,
            now.unwrap_or_else(|| self.origin.elapsed()),
        )?;
        let mut address = 0;
        if self.timeline.enabled() && (!self.frozen || !self.timeline.has_history()) {
            let [x, y] = size.map(|n| n.div_ceil(64));
            let bins = u64::from(x) * u64::from(y) * 256;
            if bins > u64::from(u32::MAX) + 1 {
                return Err(Error::InvalidInput("exposure histogram index overflow"));
            }
            let bytes = bins * 4;
            if self
                .histogram
                .as_ref()
                .is_none_or(|buffer| buffer.size < bytes)
            {
                self.histogram = Some(Buffer::resident(
                    gpu,
                    bytes,
                    vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                )?);
            }
            address = self
                .histogram
                .as_ref()
                .expect("allocated histogram")
                .address();
        }
        Ok(Push {
            prime: self.prime.to_array(),
            frame: frame.to_words(),
            histogram: address,
            state: self.state.address(),
        })
    }
}

/// 管线布局和输入格式随输出模式切换，曝光缓冲与时序始终归会话所有。
pub(crate) struct Program {
    device: ash::Device,
    measure: vk::Pipeline,
    update: vk::Pipeline,
}

impl Program {
    pub(crate) fn new(gpu: &Gpu, layout: vk::PipelineLayout, rr: bool) -> Result<Self> {
        let measure = create_pipeline(
            &gpu.device,
            layout,
            if rr {
                exposure::HISTOGRAM_RR_SPV
            } else {
                exposure::HISTOGRAM_SPV
            },
            c"histogram_main",
        )?;
        let measure =
            scopeguard::guard(measure, |h| unsafe { gpu.device.destroy_pipeline(h, None) });
        let update = create_pipeline(&gpu.device, layout, exposure::UPDATE_SPV, c"update_main")?;
        Ok(Self {
            device: gpu.device.clone(),
            measure: scopeguard::ScopeGuard::into_inner(measure),
            update,
        })
    }
    /// 调用前已绑定含 HDR film 的描述符，调用后同一布局的显示入口可见曝光。
    pub(crate) unsafe fn record(
        &self,
        cmd: vk::CommandBuffer,
        layout: vk::PipelineLayout,
        push: &Push,
    ) {
        let stage = vk::PipelineStageFlags::COMPUTE_SHADER;
        let access = vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE;
        let barrier = || unsafe {
            self.device.cmd_pipeline_barrier(
                cmd,
                stage,
                stage,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(access)
                    .dst_access_mask(access)],
                &[],
                &[],
            );
        };
        let upload = |params: &Push| unsafe {
            self.device.cmd_push_constants(
                cmd,
                layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                bytemuck::bytes_of(params),
            );
        };
        unsafe {
            upload(push);
            if push.histogram != 0 {
                barrier();
                self.device
                    .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.measure);
                self.device.cmd_dispatch(
                    cmd,
                    push.frame[0].div_ceil(64),
                    push.frame[1].div_ceil(64),
                    1,
                );
                barrier();
                self.device
                    .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.update);
                if push.frame[7] > 64 {
                    self.device.cmd_dispatch(cmd, 64, 1, 1);
                    barrier();
                    let mut reduced = *push;
                    reduced.frame[7] = 64;
                    upload(&reduced);
                }
                self.device.cmd_dispatch(cmd, 1, 1, 1);
                barrier();
            }
        }
    }
}
impl Drop for Program {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.measure, None);
            self.device.destroy_pipeline(self.update, None);
        }
    }
}
