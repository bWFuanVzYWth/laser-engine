//! 实验用完整二叉层次。只处理独占显示目标的方形流，原始有序场景仍由应用持有。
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
    kernels: [ComputePipeline; 4],
    nodes: Option<Buffer>,
    maxima: Option<Buffer>,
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
            self.run(*cmd, 2, push, [groups, 1, 1], Publish::Draw);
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
        let data = self.maxima.as_ref().unwrap().read()?;
        let max = data
            .chunks_exact(4)
            .take(groups as usize)
            .map(|x| u32::from_ne_bytes(x.try_into().unwrap()))
            .max()
            .unwrap();
        Ok((max <= 64).then_some(max))
    }
}

impl Overlay {
    pub(crate) fn try_tree(
        &mut self,
        gpu: &Gpu,
        extent: [u32; 2],
        tree: &SquareTree,
    ) -> Result<Option<u32>> {
        self.discard();
        self.planner.invalidate();
        self.square_active = false;
        self.bin_plan = None;
        let [w, h] = extent;
        let tiles = u64::from(w.div_ceil(16)) * u64::from(h.div_ceil(16));
        if !(1..=15).contains(&tree.depth)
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
            || tiles > u64::from(self.limit) / 2048
            || tiles > 65535 * 32
        {
            return Ok(None);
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
        let tiles = tiles as u32;
        let n = tiles * 4;
        let len = 2u32 << tree.depth;
        if self.squares.is_none() {
            self.squares = Some(Squares::new(gpu)?);
        }
        let s = self.squares.as_mut().unwrap();
        let alloc = |b: &mut Option<Buffer>, bytes: u32, host: bool| -> Result<u64> {
            if bytes > self.limit {
                return Err(crate::Error::InvalidInput("square stream too large"));
            }
            if b.as_ref().is_none_or(|x| x.size < bytes as u64) {
                *b = Some(Buffer::new(
                    gpu,
                    bytes as u64,
                    vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                    host,
                )?);
            }
            Ok(b.as_ref().unwrap().address())
        };
        alloc(&mut s.nodes, len * 32, false)?;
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
            tiles: alloc(&mut s.headers, tiles * 16, false)?,
            grid: alloc(&mut s.lists, n * 132, false)?,
            filtered: alloc(&mut s.maxima, n.div_ceil(128) * 4, true)?,
            filtered_count: tiles,
            extent,
            transform: extent.map(|x| 2. / x as f32),
            dirty_count: n,
            ..Default::default()
        };
        let Some(max) = s.certify(gpu, push, tree.depth)? else {
            return Ok(None);
        };
        self.push = Push {
            filtered: alloc(&mut self.filtered, tiles * 2048, false)?,
            ..push
        };
        self.count = tiles;
        self.square_active = true;
        Ok(Some(max))
    }
}
