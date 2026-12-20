//! 显式启用的 GPU 分阶段时间戳；普通渲染不创建 query pool，也不录制时间戳。
use crate::{Error, Result, gpu::Gpu};
use ash::vk;
use std::time::Duration;

pub(crate) const QUERY_COUNT: u32 = 12;
/// 同一帧、同一队列的 GPU 阶段耗时；索引包含逐帧构建的加速结构。
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuStageTimes {
    pub guide: Duration,
    pub pre_trace: Duration,
    pub path_trace: Duration,
    /// 单带时记录首个入口。多带交错执行时包含所有带的全部入口。
    pub first_ray_pass: Duration,
    pub ray_index_build: Duration,
    pub following_ray_passes: Duration,
    pub reconstruction: Duration,
    /// 提交内的测光显示链，含可选泛光，不含覆盖层、拷贝与呈现。未执行时只计时间戳间隔。
    pub metered_display: Duration,
    /// 二维重建与合成，不含最终显示编码。
    pub overlay: Duration,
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
                    .query_count(QUERY_COUNT),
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
        let mut ticks = [0u64; QUERY_COUNT as usize];
        unsafe {
            gpu.device.get_query_pool_results(
                self.pool,
                0,
                &mut ticks,
                vk::QueryResultFlags::TYPE_64,
            )?
        };
        let span = |start: usize, end: usize| {
            Duration::from_secs_f64(
                (ticks[end].wrapping_sub(ticks[start]) & self.mask) as f64 * self.period * 1e-9,
            )
        };
        Ok(GpuStageTimes {
            guide: span(0, 1),
            pre_trace: span(2, 3),
            path_trace: span(4, 5),
            first_ray_pass: span(4, 8),
            ray_index_build: span(8, 9),
            following_ray_passes: span(9, 5),
            reconstruction: span(6, 7),
            metered_display: span(7, 10),
            overlay: span(10, 11),
        })
    }
}
