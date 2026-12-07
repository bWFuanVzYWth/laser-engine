//! 显式启用的 GPU 分阶段时间戳；普通渲染不创建 query pool，也不录制时间戳。
use crate::{Error, Result, gpu::Gpu};
use ash::vk;
use std::time::Duration;
/// 同一帧、同一队列的 GPU 阶段耗时；不含上传、建加速结构、呈现或 CPU 围栏等待。
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuStageTimes {
    pub guide: Duration,
    pub pre_trace: Duration,
    pub path_trace: Duration,
    pub reconstruction: Duration,
}
/// pool 由唯一 RayDispatch 持有，等待其 fence 后读取/重置，设备 idle 后销毁。
pub(crate) struct Timer {
    pub pool: vk::QueryPool,
    period: f64,
    mask: u64,
    pub submitted: bool,
}
impl Timer {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        let properties = unsafe { gpu.instance.get_physical_device_properties(gpu.physical) };
        let queues = unsafe {
            gpu.instance
                .get_physical_device_queue_family_properties(gpu.physical)
        };
        let bits = queues[gpu.queue_family as usize].timestamp_valid_bits;
        if bits == 0 {
            return Err(Error::InvalidInput("queue timestamps unsupported"));
        }
        let pool = unsafe {
            gpu.device.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TIMESTAMP)
                    .query_count(8),
                None,
            )?
        };
        Ok(Self {
            pool,
            period: f64::from(properties.limits.timestamp_period),
            mask: u64::MAX >> (64 - bits),
            submitted: false,
        })
    }
    pub unsafe fn stamp(&self, gpu: &Gpu, cmd: vk::CommandBuffer, index: u32) {
        unsafe {
            gpu.device.cmd_write_timestamp(
                cmd,
                vk::PipelineStageFlags::ALL_COMMANDS,
                self.pool,
                index,
            )
        };
    }
    pub fn read(&self, gpu: &Gpu) -> Result<GpuStageTimes> {
        if !self.submitted {
            return Err(Error::InvalidInput("no submitted stage timestamps"));
        }
        let mut ticks = [0u64; 8];
        unsafe {
            gpu.device.get_query_pool_results(
                self.pool,
                0,
                &mut ticks,
                vk::QueryResultFlags::TYPE_64,
            )?
        };
        let time = |i: usize| {
            Duration::from_secs_f64(
                (ticks[i + 1].wrapping_sub(ticks[i]) & self.mask) as f64 * self.period * 1e-9,
            )
        };
        Ok(GpuStageTimes {
            guide: time(0),
            pre_trace: time(2),
            path_trace: time(4),
            reconstruction: time(6),
        })
    }
}
