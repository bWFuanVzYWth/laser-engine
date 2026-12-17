//! 在显示变换后叠加二维图元，避免 UI 进入曝光、辉光和重建历史。
use crate::compute::ComputePipeline;
use crate::gpu::{Buffer, color_range};
use crate::{Result, gpu::Gpu};
use ash::vk;
use render2d_gpu::{Frame2d, Kernel, Options, Planner, ReconstructionFilter, Work};

#[derive(Default, PartialEq)]
enum CacheState {
    #[default]
    Empty,
    Prepared,
    Recorded,
    Submitted,
}

#[repr(C)]
#[derive(Default, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Push {
    instances: u64,
    outlines: u64,
    scale: [f32; 2],
    transform: [f32; 2],
    tiles: u64,
    area_base: u32,
    filtered_count: u32,
    filtered: u64,
    extent: [u32; 2],
    grid: u64,
    grid_start: u32,
    grid_count: u32,
    dirty_start: u32,
    dirty_count: u32,
    stride: u32,
    clip_base: u32,
    spatial_end: u32,
    area_lookup: u32,
    stamp_lookup: u32,
    stamp_base: u32,
}
const STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::ALL_GRAPHICS;
struct Target {
    view: vk::ImageView,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    filtered: vk::Pipeline,
    device: ash::Device,
    pass: vk::RenderPass,
    framebuffer: vk::Framebuffer,
}
impl Target {
    fn detach(&mut self) {
        unsafe {
            self.device
                .destroy_framebuffer(std::mem::take(&mut self.framebuffer), None);
            self.device
                .destroy_image_view(std::mem::take(&mut self.view), None);
        }
    }
}
impl Drop for Target {
    fn drop(&mut self) {
        self.detach();
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline(self.filtered, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_render_pass(self.pass, None);
        }
    }
}

/// 唯一设备会话拥有队列、命令池和显示图像。先释放绘制管线，再释放目标。
pub(crate) struct Overlay {
    limit: u32,
    target: Target,
    planner: Planner,
    options: Options,
    work: Work,
    state: CacheState,
    buffer: Option<Upload>,
    curves: Option<Upload>,
    copied: usize,
    outline_id: u64,
    push: Push,
    tiles: Option<Upload>,
    pipelines: [Option<ComputePipeline>; Kernel::COUNT],
    bins: Option<Vec<ComputePipeline>>,
    driven: bool,
    grid: Option<Buffer>,
    filtered: Option<Buffer>,
    count: u32,
}
impl Overlay {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        let attachment = [vk::AttachmentDescription::default()
            .format(vk::Format::R16G16B16A16_SFLOAT)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::GENERAL)
            .final_layout(vk::ImageLayout::GENERAL)];
        let color = [vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
        let subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color)];
        let dependencies = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                // 背景可能来自显示计算，也可能来自离屏清屏命令。
                .src_stage_mask(
                    vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER,
                )
                .src_access_mask(vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_access_mask(
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                ),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_stage_mask(
                    vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::COMPUTE_SHADER,
                )
                .dst_access_mask(
                    vk::AccessFlags::TRANSFER_READ
                        | vk::AccessFlags::SHADER_READ
                        | vk::AccessFlags::SHADER_WRITE,
                ),
        ];
        let info = vk::RenderPassCreateInfo::default()
            .attachments(&attachment)
            .subpasses(&subpass)
            .dependencies(&dependencies);
        let pass = unsafe { gpu.device.create_render_pass(&info, None)? };
        let mut target = Target {
            view: Default::default(),
            layout: Default::default(),
            pipeline: Default::default(),
            filtered: Default::default(),
            device: gpu.device.clone(),
            pass,
            framebuffer: vk::Framebuffer::null(),
        };
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(STAGES)
            .size(size_of::<Push>() as u32)];
        target.layout = unsafe {
            target.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )?
        };
        target.pipeline = target.create_pipeline(render2d_gpu::JUMP_BOX, c"jump_box_main")?;
        target.filtered = target.create_pipeline(render2d_gpu::FILTERED, c"filtered_main")?;
        let stamp_enabled = std::env::var("LASER_STAMP").as_deref() == Ok("1");
        Ok(Self {
            target,
            planner: Planner::default(),
            limit: unsafe { gpu.instance.get_physical_device_properties(gpu.physical) }
                .limits
                .max_storage_buffer_range
                .min(render2d_gpu::MAX_BUFFER_BYTES as u32)
                & !3,
            work: Work::default(),
            state: CacheState::Empty,
            buffer: None,
            curves: None,
            copied: 0,
            outline_id: 0,
            push: Push::default(),
            tiles: None,
            pipelines: Default::default(),
            bins: None,
            driven: false,
            options: Options {
                glyph_enabled: std::env::var("LASER_GLYPH").as_deref() == Ok("1"),
                stamp_enabled,
                area_enabled: std::env::var("LASER_AREA").as_deref() == Ok("1"),
                edge_rows: std::env::var("LASER_EDGE_ROWS").as_deref() == Ok("1"),
            },
            grid: None,
            filtered: None,
            count: 0,
        })
    }
    pub(crate) fn detach(&mut self) {
        self.target.detach();
    }
    pub(crate) fn discard(&mut self) {
        self.count = 0;
        self.state = CacheState::Empty;
    }
    #[cfg(test)]
    pub(crate) fn work(&self) -> (u32, u32) {
        (self.push.dirty_count, self.push.grid_count)
    }
    pub(crate) fn submitted(&mut self) {
        if self.state == CacheState::Recorded {
            self.state = CacheState::Submitted;
        }
    }
    pub(crate) fn update(&mut self, gpu: &Gpu, frame: &Frame2d) -> Result<()> {
        self.count = 0;
        // 调用前已等待上一帧栅栏。未提交、重复准备和失败均不能复用待写槽。
        if std::mem::take(&mut self.state) != CacheState::Submitted || !frame.cache_enabled() {
            self.planner.invalidate();
        }
        if frame.tile_count() == 0 {
            return Ok(());
        }
        // 先检查完整布局，失败时不替换已分配的缓冲。
        let filtered_bytes = if frame.filter() == ReconstructionFilter::Mitchell {
            const _: () = assert!(Frame2d::TILE_SIDE == 16);
            u64::from(frame.tile_count()) * 256 * 8
        } else {
            0
        };
        if filtered_bytes > 0
            && self
                .filtered
                .as_ref()
                .is_none_or(|b| b.size < filtered_bytes)
        {
            self.planner.invalidate();
        }
        let plan = self.planner.plan(frame, self.options)?;
        self.driven = frame.device_bin_bytes() != 0;
        for bytes in [
            frame.instances().len() as u64,
            frame.outlines().len() as u64,
            plan.tiles.data.len() as u64 + size_of_val(plan.tail) as u64,
            plan.bytes,
            filtered_bytes,
        ] {
            if bytes > u64::from(self.limit) {
                return Err(render2d_gpu::Error::BufferTooLarge {
                    bytes: bytes as usize,
                    limit: self.limit as usize,
                }
                .into());
            }
        }
        // Box 无计算管线和中间缓冲开销，首次启用 Mitchell 时才创建。
        let filtered = if filtered_bytes > 0 {
            if self
                .filtered
                .as_ref()
                .is_none_or(|b| b.size < filtered_bytes)
            {
                self.filtered = Some(Buffer::new(
                    gpu,
                    capacity(filtered_bytes, self.limit),
                    vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                    false,
                )?);
            }
            self.filtered.as_ref().unwrap().address()
        } else {
            0
        };
        self.work = plan.work;
        let render2d_gpu::TilePlan {
            data,
            grid_count,
            dirty_start,
            dirty_count,
        } = plan.tiles;
        let cached = plan.cached;
        let bytes = plan.bytes;
        if cached && dirty_count == 0 {
            // 仅顶点读取旧块头的原点，片元按槽号读取已完成的前景。
            self.push.filtered_count = frame.tile_count();
            self.push.grid_count = 0;
            self.push.dirty_count = 0;
            self.count = frame.tile_count();
            self.state = CacheState::Prepared;
            return Ok(());
        }
        if self.driven && self.bins.is_none() {
            self.bins = Some(
                render2d_gpu::DEVICE_BINS
                    .into_iter()
                    .zip([
                        c"bin_count",
                        c"bin_scan",
                        c"bin_scatter",
                        c"bin_rows",
                        c"split_main",
                        c"rect_main",
                        c"jump_main",
                    ])
                    .map(|(code, name)| {
                        ComputePipeline::new(gpu, code, name, size_of::<Push>() as u32)
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        for task in self.work.stages.iter().chain(&self.work.batches) {
            let index = task.kernel as usize;
            if task.count == 0 || self.pipelines[index].is_some() {
                continue;
            }
            use Kernel::*;
            let (shader, entry) = match task.kernel {
                AxisGrid => (render2d_gpu::AXIS_GRID, c"axis_grid_main"),
                AxisProject => (render2d_gpu::AXIS_PROJECT, c"axis_project_main"),
                AxisRows => (render2d_gpu::AXIS_ROWS, c"axis_rows_main"),
                AxisPack => (render2d_gpu::AXIS_PACK, c"axis_pack_main"),
                AxisNarrow => (render2d_gpu::AXIS_NARROW, c"axis_narrow_main"),
                AxisStripe => (render2d_gpu::AXIS_STRIPE, c"axis_stripe_main"),
                AxisVertical => (render2d_gpu::AXIS_VERTICAL, c"axis_vertical_main"),
                AxisCell => (render2d_gpu::AXIS_CELL, c"axis_cell_main"),
                Grid => (render2d_gpu::GRID, c"grid_main"),
                GlyphGrid => (render2d_gpu::GLYPH_GRID, c"glyph_grid_main"),
                Integrate => (render2d_gpu::AREA, c"area_main"),
                Stamp => (render2d_gpu::STAMP, c"stamp_main"),
                Glyph => (render2d_gpu::GLYPH, c"glyph_main"),
                GlyphGather => (render2d_gpu::GLYPH_GATHER, c"glyph_gather_main"),
                Gather => (render2d_gpu::GATHER, c"gather_main"),
                AreaPath => (render2d_gpu::REUSE_MITCHELL[0], c"path_main"),
                AreaSpatial => (render2d_gpu::REUSE_MITCHELL[1], c"path_main"),
                SpatialEdge => (render2d_gpu::SPATIAL_EDGE_MITCHELL, c"edge_main"),
                Spatial => (render2d_gpu::SPATIAL_MITCHELL, c"path_main"),
                Edge => (render2d_gpu::EDGE_MITCHELL, c"edge_main"),
                Path => (render2d_gpu::PATH_MITCHELL, c"path_main"),
                Jump => (render2d_gpu::JUMP, c"jump_main"),
            };
            self.pipelines[index] = Some(ComputePipeline::new(
                gpu,
                shader,
                entry,
                size_of::<Push>() as u32,
            )?);
        }
        let grid = if self.driven
            || grid_count > 0
            || self.work.area.count > 0
            || self.work.stamp.glyphs
        {
            if self.grid.as_ref().is_none_or(|b| b.size < bytes) {
                let capacity = capacity(bytes, self.limit);
                self.grid = Some(Buffer::new(
                    gpu,
                    capacity,
                    vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                        | vk::BufferUsageFlags::INDIRECT_BUFFER,
                    false,
                )?);
            }
            self.grid.as_ref().unwrap().address()
        } else {
            0
        };
        let instances = frame.instances();
        let outlines = frame.outlines();
        let base = upload(gpu, self.limit, &mut self.buffer, instances, 0, &[])?;
        let prefix = if self.outline_id == frame.outline_id() {
            self.copied
        } else {
            0
        };
        let glyphs = if outlines.is_empty() {
            base
        } else {
            upload(gpu, self.limit, &mut self.curves, outlines, prefix, &[])?
        };
        self.outline_id = frame.outline_id();
        self.copied = frame.persistent_bytes();
        self.push = Push {
            instances: base,
            outlines: glyphs,
            scale: [frame.scale(); 2],
            tiles: if self.driven {
                0
            } else {
                upload(
                    gpu,
                    self.limit,
                    &mut self.tiles,
                    data,
                    0,
                    bytemuck::cast_slice(plan.tail),
                )?
            },
            dirty_start,
            dirty_count,
            stride: frame.reference_stride(),
            clip_base: frame.tile_count() * 4,
            spatial_end: (frame.persistent_bytes() / 4) as u32,
            area_lookup: self.work.area.lookup,
            area_base: self.work.area.base,
            stamp_base: self.work.stamp.base,
            stamp_lookup: self.work.stamp.lookup,
            filtered_count: if filtered == 0 {
                0
            } else {
                frame.tile_count() | (u32::from(self.driven) << 31)
            },
            filtered,
            extent: frame.extent(),
            grid,
            grid_start: self.work.stages[0].start,
            grid_count,
            transform: frame.extent().map(|s| 2. / s as f32),
        };
        if cached {
            self.state = CacheState::Prepared;
        }
        self.count = frame.tile_count();
        Ok(())
    }
    pub(crate) fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        extent: vk::Extent2D,
        image: vk::Image,
    ) -> Result<()> {
        if self.count == 0 {
            if self.state == CacheState::Recorded {
                self.state = CacheState::Empty;
            }
            return Ok(());
        }
        let target = &mut self.target;
        if target.framebuffer == vk::Framebuffer::null() {
            // 显示变换与合成共用线性 BT.709 半精度附件。
            target.detach();
            let mut usage = vk::ImageViewUsageCreateInfo::default()
                .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT);
            target.view = unsafe {
                target.device.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(vk::Format::R16G16B16A16_SFLOAT)
                        .subresource_range(color_range())
                        .push_next(&mut usage),
                    None,
                )?
            };
            let attachments = [target.view];
            let info = vk::FramebufferCreateInfo::default()
                .render_pass(target.pass)
                .attachments(&attachments)
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            target.framebuffer = unsafe { target.device.create_framebuffer(&info, None)? };
        }
        let dirty = self.push.dirty_count;
        if self.driven {
            let d = &target.device;
            let commands = self.grid.as_ref().unwrap().raw;
            let groups = dirty.div_ceil(256);
            // 前两步生成局部秩、全局前缀和间接参数。散射后两列任务由设备消费。
            for (i, k) in self.bins.as_ref().unwrap().iter().enumerate() {
                if (i == 4 && self.push.grid_count == 0) || (i == 5 && self.push.dirty_start == 0) {
                    continue;
                }
                unsafe {
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, k.pipeline);
                    d.cmd_push_constants(
                        cmd,
                        k.layout,
                        vk::ShaderStageFlags::COMPUTE,
                        0,
                        bytemuck::bytes_of(&self.push),
                    );
                    match i {
                        0 | 2 => d.cmd_dispatch(cmd, groups, 1, 1),
                        1 => d.cmd_dispatch(cmd, 1, 1, 1),
                        3 => d.cmd_dispatch_indirect(cmd, commands, 32),
                        4 => {
                            let count = self.push.grid_count;
                            d.cmd_dispatch(cmd, 64, count.min(65535), count.div_ceil(65535))
                        }
                        5 => {
                            let count = self.push.dirty_start;
                            d.cmd_dispatch(cmd, count.min(65535), 4, count.div_ceil(65535))
                        }
                        6 => d.cmd_dispatch_indirect(cmd, commands, 0),
                        _ => unreachable!(),
                    }
                    // 两个重建核的输出范围互斥，最后统一发布。
                    if i == 5 {
                        continue;
                    }
                    let mut stage = vk::PipelineStageFlags::COMPUTE_SHADER;
                    let mut access = vk::AccessFlags::SHADER_READ;
                    if i == 0 {
                        access |= vk::AccessFlags::SHADER_WRITE;
                    }
                    if i == 1 {
                        stage |= vk::PipelineStageFlags::DRAW_INDIRECT;
                        access |= vk::AccessFlags::INDIRECT_COMMAND_READ;
                    }
                    if i == 6 {
                        stage = vk::PipelineStageFlags::VERTEX_SHADER
                            | vk::PipelineStageFlags::FRAGMENT_SHADER;
                    }
                    d.cmd_pipeline_barrier(
                        cmd,
                        vk::PipelineStageFlags::COMPUTE_SHADER,
                        stage,
                        vk::DependencyFlags::empty(),
                        &[vk::MemoryBarrier::default()
                            .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                            .dst_access_mask(access)],
                        &[],
                        &[],
                    );
                }
            }
        } else if dirty != 0 {
            let d = &target.device;
            unsafe {
                for stage in self.work.stages {
                    let jobs = stage.count;
                    if jobs == 0 {
                        continue;
                    }
                    let grid = self.pipelines[stage.kernel as usize].as_ref().unwrap();
                    let push = Push {
                        grid_start: stage.start,
                        grid_count: jobs,
                        ..self.push
                    };
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, grid.pipeline);
                    d.cmd_push_constants(
                        cmd,
                        grid.layout,
                        vk::ShaderStageFlags::COMPUTE,
                        0,
                        bytemuck::bytes_of(&push),
                    );
                    d.cmd_dispatch(cmd, jobs.min(65535), jobs.div_ceil(65535), 1);
                    d.cmd_pipeline_barrier(
                        cmd,
                        vk::PipelineStageFlags::COMPUTE_SHADER,
                        vk::PipelineStageFlags::COMPUTE_SHADER,
                        vk::DependencyFlags::empty(),
                        &[vk::MemoryBarrier::default()
                            .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                            .dst_access_mask(vk::AccessFlags::SHADER_READ)],
                        &[],
                        &[],
                    );
                }
                // 各批写入互斥的物理槽，共用后续片元读取屏障。
                for batch in self.work.batches {
                    let count = batch.count;
                    let index = batch.kernel as usize;
                    if count == 0 {
                        continue;
                    }
                    let filter = self.pipelines[index].as_ref().unwrap();
                    let push = Push {
                        dirty_count: count,
                        dirty_start: self.push.dirty_start + batch.start,
                        ..self.push
                    };
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, filter.pipeline);
                    d.cmd_push_constants(
                        cmd,
                        filter.layout,
                        vk::ShaderStageFlags::COMPUTE,
                        0,
                        bytemuck::bytes_of(&push),
                    );
                    d.cmd_dispatch(cmd, count.min(65535), 4, count.div_ceil(65535));
                }
                d.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                        .dst_access_mask(vk::AccessFlags::SHADER_READ)],
                    &[],
                    &[],
                );
            }
        }
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(target.pass)
            .framebuffer(target.framebuffer)
            .render_area(vk::Rect2D::default().extent(extent));
        unsafe {
            target
                .device
                .cmd_begin_render_pass(cmd, &begin, vk::SubpassContents::INLINE);
        }
        let d = &target.device;
        unsafe {
            d.cmd_bind_pipeline(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                if self.push.filtered_count != 0 {
                    target.filtered
                } else {
                    target.pipeline
                },
            );
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport::default()
                    .width(extent.width as f32)
                    .height(extent.height as f32)
                    .max_depth(1.)],
            );
            d.cmd_push_constants(
                cmd,
                target.layout,
                STAGES,
                0,
                bytemuck::bytes_of(&self.push),
            );
            d.cmd_set_scissor(
                cmd,
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent,
                }],
            );
            if self.driven {
                d.cmd_draw_indirect(cmd, self.grid.as_ref().unwrap().raw, 16, 1, 16);
            } else {
                d.cmd_draw(cmd, 6, self.count, 0, 0);
            }
            d.cmd_end_render_pass(cmd);
        }
        self.count = 0;
        if self.state == CacheState::Prepared {
            self.state = CacheState::Recorded;
        }
        Ok(())
    }
}
impl Target {
    fn create_pipeline(&self, bytes: &[u8], entry: &std::ffi::CStr) -> Result<vk::Pipeline> {
        let d = &self.device;
        unsafe {
            let module = |bytes: &[u8]| -> Result<_> {
                let code = ash::util::read_spv(&mut std::io::Cursor::new(bytes))?;
                let m = d.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&code),
                    None,
                )?;
                Ok(scopeguard::guard(m, |m| d.destroy_shader_module(m, None)))
            };
            let vert = module(render2d_gpu::VERTEX)?;
            let frag = module(bytes)?;
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .module(*vert)
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .name(c"vertex_main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .module(*frag)
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .name(entry),
            ];
            let vertex = vk::PipelineVertexInputStateCreateInfo::default();
            let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
            let viewport = vk::PipelineViewportStateCreateInfo::default()
                .viewport_count(1)
                .scissor_count(1);
            let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.);
            let samples = vk::PipelineMultisampleStateCreateInfo::default()
                .rasterization_samples(vk::SampleCountFlags::TYPE_1);
            let attachments = [vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_write_mask(vk::ColorComponentFlags::RGBA)];
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
            let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
            let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
            let info = vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&vertex)
                .input_assembly_state(&assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&samples)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(self.layout)
                .render_pass(self.pass);
            Ok(
                d.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
                    .map_err(|(_, e)| e)?[0],
            )
        }
    }
}

// 映射随分配一起释放。前帧完成后才允许 CPU 独占改写，着色器只读。
struct Upload {
    buffer: Buffer,
    mapped: std::ptr::NonNull<u8>,
}
impl Upload {
    fn new(buffer: Buffer) -> Result<Self> {
        let mapped = buffer.map_upload()?;
        Ok(Self { buffer, mapped })
    }
}

// 前帧 fence 已完成。扩容时复制整个前缀，映射失败时保留原缓冲和原代次。
// 小缓冲倍增，大缓冲最多留 8 MiB 余量，靠近设备上限时按实际需求分配。
fn capacity(bytes: u64, limit: u32) -> u64 {
    let rounded = bytes
        .next_power_of_two()
        .min(bytes.next_multiple_of(8 << 20));
    if rounded > u64::from(limit) {
        bytes
    } else {
        rounded
    }
}
fn upload(
    gpu: &Gpu,
    limit: u32,
    slot: &mut Option<Upload>,
    bytes: &[u8],
    prefix: usize,
    tail: &[u8],
) -> Result<u64> {
    let size = bytes.len() as u64 + tail.len() as u64;
    let replacement = if slot.as_ref().is_none_or(|old| old.buffer.size < size) {
        let size = capacity(size, limit);
        let usage = vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS;
        let fallback = || Buffer::new(gpu, size, usage, true).and_then(Upload::new);
        Some(if std::env::var("LASER_LOCAL").as_deref() != Ok("1") {
            fallback()?
        } else {
            Buffer::mapped_local(gpu, size, usage)
                .and_then(Upload::new)
                .or_else(|_| fallback())?
        })
    } else {
        None
    };
    let start = if replacement.is_some() || prefix > bytes.len() {
        0
    } else {
        prefix
    };
    let buffer = replacement.as_ref().or(slot.as_ref()).unwrap();
    if start < bytes.len() || !tail.is_empty() {
        let ptr = buffer.mapped.as_ptr();
        unsafe {
            ptr.add(start)
                .copy_from_nonoverlapping(bytes[start..].as_ptr(), bytes.len() - start);
            ptr.add(bytes.len())
                .copy_from_nonoverlapping(tail.as_ptr(), tail.len());
        }
    }
    let address = buffer.buffer.address();
    if replacement.is_some() {
        *slot = replacement;
    }
    Ok(address)
}

#[cfg(all(test, feature = "standalone"))]
#[path = "overlay_test.rs"]
mod tests;
