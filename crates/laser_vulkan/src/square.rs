//! 完整二叉层次。只处理独占显示目标的方形流，原始有序场景仍由应用持有。
use super::*;
use color::PremulLinearBt709 as Color;
use laser_gpu::{BufferView, Count, Source, Stream};

/// 分形示例的生成参数。坐标以逻辑左上角为原点，y 向上，背景须不透明。
#[derive(Clone, Copy)]
pub struct SquareTree {
    pub origin: [f32; 2],
    pub side: f32,
    pub fill: f32,
    pub split: [f32; 2],
    pub scale: f32,
    pub depth: u32,
    pub background: Color,
    pub palette: [Color; 16],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    origin: [f32; 2],
    side: f32,
    fill: f32,
    split: [f32; 2],
    scale: f32,
    depth: u32,
    background: [f32; 4],
    palette: [[f32; 4]; 16],
}

const _: () = assert!(size_of::<Params>() == 304);

pub(super) struct Squares {
    kernels: [ComputePipeline; 6],
    nodes: Option<Buffer>,
    maxima: Option<Upload>,
    params: Option<Upload>,
    headers: Option<Buffer>,
    lists: Option<Buffer>,
}

impl Squares {
    fn new(gpu: &Gpu) -> Result<Self> {
        let make = |src: &[u8], name: &std::ffi::CStr| {
            ComputePipeline::new(gpu, src, name, size_of::<Push>() as u32)
        };
        Ok(Self {
            kernels: [
                make(
                    include_bytes!(concat!(env!("OUT_DIR"), "/square_produce.spv")),
                    c"produce",
                )?,
                make(
                    include_bytes!(concat!(env!("OUT_DIR"), "/square_bounds.spv")),
                    c"bounds",
                )?,
                make(
                    include_bytes!(concat!(env!("OUT_DIR"), "/square_collect.spv")),
                    c"collect",
                )?,
                make(
                    include_bytes!(concat!(env!("OUT_DIR"), "/square_resolve.spv")),
                    c"resolve",
                )?,
                make(
                    include_bytes!(concat!(env!("OUT_DIR"), "/square_resolve_dense.spv")),
                    c"resolve_dense",
                )?,
                make(
                    include_bytes!(concat!(env!("OUT_DIR"), "/square_collect_dense.spv")),
                    c"collect_dense",
                )?,
            ],
            nodes: None,
            maxima: None,
            params: None,
            headers: None,
            lists: None,
        })
    }
    pub(super) fn run(
        &self,
        cmd: vk::CommandBuffer,
        k: usize,
        push: Push,
        groups: [u32; 3],
        publish: Publish<crate::compute::Consumer>,
    ) {
        crate::compute::record(
            cmd,
            Stage {
                kernel: &self.kernels[k],
                inputs: push,
                outputs: (),
                launch: Launch::Direct(groups),
                publish,
            },
            |p, ()| p,
        );
    }
    // 只回传每组的最大占用。几何、层次和有序桶留在设备。任何越界都在写显示目标前回退。
    fn certify(&self, gpu: &Gpu, push: Push, depth: u32) -> Result<Option<u32>> {
        let groups = push.dirty_count.div_ceil(128);
        let command = gpu.commands()?;
        unsafe {
            let d = &gpu.device;
            let cmd = scopeguard::guard(command, |c| d.free_command_buffers(gpu.pool, &[c]));
            d.begin_command_buffer(
                *cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            self.run(
                *cmd,
                0,
                push,
                [(2u32 << depth).div_ceil(128), 1, 1],
                Publish::ComputeWrite,
            );
            for j in (0..depth).rev() {
                let start = 1u32 << j;
                self.run(
                    *cmd,
                    1,
                    Push {
                        grid_start: start,
                        ..push
                    },
                    [start.div_ceil(128), 1, 1],
                    Publish::ComputeWrite,
                );
            }
            self.run(
                *cmd,
                if push.grid_count == 0 { 2 } else { 5 },
                push,
                [groups, 1, 1],
                Publish::Draw,
            );
            d.cmd_pipeline_barrier(
                *cmd,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::HOST | vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .dst_access_mask(vk::AccessFlags::HOST_READ | vk::AccessFlags::SHADER_READ)],
                &[],
                &[],
            );
            d.end_command_buffer(*cmd)?;
            let fence = scopeguard::guard(
                d.create_fence(&vk::FenceCreateInfo::default(), None)?,
                |f| d.destroy_fence(f, None),
            );
            d.queue_submit(
                gpu.queue,
                &[vk::SubmitInfo::default().command_buffers(&[command])],
                *fence,
            )?;
            d.wait_for_fences(&[*fence], true, u64::MAX)?;
        }
        // HOST_COHERENT，写入已由计算到主机的屏障和本次 fence 完成。
        // 只读当前前缀，缩小视口后不读取旧尾部。
        let mapped = self.maxima.as_ref().unwrap().mapped;
        let data =
            unsafe { std::slice::from_raw_parts(mapped.as_ptr().cast::<u32>(), groups as usize) };
        let max = *data.iter().max().unwrap();
        Ok((max <= 64).then_some(max))
    }
}

pub(crate) struct Plan {
    extent: [u32; 2],
    tiles: u32,
    bins: u32,
    pitch: u32,
    width: u32,
}

impl SquareTree {
    /// 投影密度只决定尝试哪一种布局。每桶的真实数量和访问量仍由设备检查。
    pub(crate) fn plan(&self, extent: [u32; 2], limit: u32) -> Option<Plan> {
        let tree = self;
        let [w, h] = extent;
        let tiles = u64::from(w.div_ceil(16)) * u64::from(h.div_ceil(16));
        if extent.contains(&0)
            || !(1..=15).contains(&tree.depth)
            || !(0.45..1.).contains(&tree.fill)
            || !tree.side.is_finite()
            || tree.side <= 0.
            || !tree.scale.is_finite()
            || tree.scale <= 0.
            || !tree.split.iter().chain(&tree.origin).all(|x| x.is_finite())
            || !tree.split.iter().all(|x| (0.0..=1.0).contains(x))
            || tree.split[1] == 0.
            || tree.side * tree.scale > 65536.
            || tree.origin.iter().any(|x| x.abs() * tree.scale > 65536.)
            || tree.background.to_array()[3] != 1.
            || tiles > u64::from(limit) / 2048
            || tiles > 65535 * 32
        {
            return None;
        }

        let side = tree.side * tree.scale;
        let layers = ((2u32 << tree.depth) - 1) as f32;
        // 以根边长的平方作参考面积。每桶估计 6.5² 层，给 64 项硬上限留出局部密度波动。
        // 只选一次，不逐档重跑。该经验值不参与覆盖或可见性判定。
        let budget = side * side * (6.5 * 6.5);
        let width = [11u32, 4, 2]
            .into_iter()
            .find(|&w| layers * (w * w) as f32 <= budget)?;
        let tiles = tiles as u32;
        let (pitch, bins) = if width == 11 {
            (0, tiles * 4)
        } else {
            let axis = |x: u32| x.div_ceil(16) * (16 / width) + 3u32.div_ceil(width);
            (axis(w), axis(w).checked_mul(axis(h))?)
        };
        if (2u32 << tree.depth) > limit / 32 || bins > limit / 132 || bins.div_ceil(128) > 65535 {
            return None;
        }
        Some(Plan {
            extent,
            tiles,
            bins,
            pitch,
            width,
        })
    }
}

impl Overlay {
    pub(crate) fn try_tree(
        &mut self,
        gpu: &Gpu,
        plan: Plan,
        tree: &SquareTree,
    ) -> Result<Option<u32>> {
        let Plan {
            extent,
            tiles,
            bins,
            pitch,
            width,
        } = plan;
        // 显式计划已选设备后才触碰设备资源。几何检查仅写树的私有缓冲。
        // 重复准备会重用上一份树的暂存区，不能留下指向旧缓冲的待提交命令。
        if self.square_active {
            self.discard();
            self.square_active = false;
        }
        let params = Params {
            origin: tree.origin,
            side: tree.side,
            fill: tree.fill,
            split: tree.split,
            scale: tree.scale,
            depth: tree.depth,
            background: tree.background.to_array(),
            palette: tree.palette.map(|c| c.to_array()),
        };
        let n = tiles * 4;
        let len = 2u32 << tree.depth;
        if self.squares.is_none() {
            self.squares = Some(Squares::new(gpu)?);
        }
        let s = self.squares.as_mut().unwrap();
        let maxima_bytes = u64::from(bins.div_ceil(128)) * 4;
        if s.maxima
            .as_ref()
            .is_none_or(|b| b.buffer.size < maxima_bytes)
        {
            s.maxima = Some(Upload::new(Buffer::new(
                gpu,
                maxima_bytes,
                vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                true,
            )?)?);
        }
        let alloc = |b: &mut Option<Buffer>, bytes: u32| -> Result<u64> {
            if bytes > self.limit {
                return Err(crate::Error::InvalidInput("square stream too large"));
            }
            if b.as_ref().is_none_or(|x| x.size < bytes as u64) {
                *b = Some(Buffer::new(
                    gpu,
                    bytes as u64,
                    vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                    false,
                )?);
            }
            Ok(b.as_ref().unwrap().address())
        };
        alloc(&mut s.nodes, len * 32)?;
        let view = BufferView::<[f32; 8], _>::new(s.nodes.as_ref().unwrap(), 0, len).unwrap();
        let stream = Stream::new(Source::Device(view), Count::Known(len)).unwrap();
        let push = Push {
            instances: bind_instances(gpu, self.limit, &mut self.buffer, &stream)?,
            outlines: upload(
                gpu,
                self.limit,
                &mut s.params,
                bytemuck::bytes_of(&params),
                0,
                &[],
            )?,
            tiles: alloc(&mut s.headers, tiles * 16)?,
            grid: alloc(&mut s.lists, bins * 132)?,
            filtered: s.maxima.as_ref().unwrap().buffer.address(),
            filtered_count: tiles,
            extent,
            transform: extent.map(|x| 2. / x as f32),
            dirty_count: bins,
            grid_count: pitch,
            grid_start: width,
            ..Default::default()
        };
        let Some(max) = s.certify(gpu, push, tree.depth)? else {
            return Ok(None);
        };
        let filtered = alloc(&mut self.filtered, tiles * 2048)?;
        self.discard();
        self.bin_plan = None;
        self.planner.invalidate();
        self.push = Push {
            dirty_count: n,
            filtered,
            ..push
        };
        self.count = tiles;
        self.square_active = true;
        Ok(Some(max))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn square_plan_checks_layout_before_submission() {
        let mut t = SquareTree {
            origin: [0.; 2],
            side: 465.,
            fill: 0.972,
            scale: 1.,
            depth: 15,
            split: [0.5; 2],
            background: Color::linear(0., 0., 0., 1.),
            palette: [Color::WHITE; 16],
        };
        let extent = [1441, 901];
        let limit = render2d_gpu::MAX_BUFFER_BYTES as u32;
        for (side, expected) in [(465., 11), (194., 4), (112., 2)] {
            t.side = side;
            let p = t.plan(extent, limit).unwrap();
            assert_eq!(p.width, expected);
            let last = if p.pitch == 0 {
                p.tiles * 4 - 1
            } else {
                let index = |a: u32| (a.div_ceil(16) * 16 - 8) / p.width + 10 / p.width;
                index(extent[1]) * p.pitch + index(extent[0])
            };
            assert_eq!(last + 1, p.bins);
            assert!(
                t.plan(extent, (p.bins * 132).max(p.tiles * 2048) - 1)
                    .is_none()
            );
        }
        t.side = 65.;
        assert!(t.plan(extent, limit).is_none());
        t.side = 465.;
        assert!(t.plan([0, 900], limit).is_none());
        assert!(t.plan([u32::MAX; 2], limit).is_none());
        t.fill = 1.;
        assert!(t.plan(extent, limit).is_none());
    }
}
