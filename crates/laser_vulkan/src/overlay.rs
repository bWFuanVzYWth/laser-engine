//! 在显示变换后叠加二维图元，避免 UI 进入曝光、辉光和重建历史。
use crate::gpu::{Buffer, color_range};
use crate::{Result, gpu::Gpu};
use ash::vk;
use render2d_gpu::{Batch, Frame2d};

#[repr(C)]
#[derive(Default, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Push {
    instances: u64,
    outlines: u64,
    scale: [f32; 2],
    transform: [f32; 2],
    clip: [f32; 4],
}
const STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::ALL_GRAPHICS;
struct Target {
    view: vk::ImageView,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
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
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_render_pass(self.pass, None);
        }
    }
}

/// 唯一设备会话拥有队列、命令池和显示图像。先释放绘制管线，再释放目标。
pub(crate) struct Overlay {
    target: Target,
    buffer: Option<Buffer>,
    curves: Option<Buffer>,
    copied: usize,
    outline_id: u64,
    push: Push,
    jobs: Vec<Batch>,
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
            device: gpu.device.clone(),
            pass,
            framebuffer: vk::Framebuffer::null(),
        };
        target.create_pipeline()?;
        Ok(Self {
            target,
            buffer: None,
            curves: None,
            copied: 0,
            outline_id: 0,
            push: Push::default(),
            jobs: Vec::new(),
        })
    }
    pub(crate) fn detach(&mut self) {
        self.target.detach();
    }
    pub(crate) fn discard(&mut self) {
        self.jobs.clear();
    }
    pub(crate) fn update(&mut self, gpu: &Gpu, frame: &Frame2d) -> Result<()> {
        self.jobs.clear();
        if frame.batches().is_empty() {
            return Ok(());
        }
        let instances = frame.instances();
        let outlines = frame.outlines();
        let base = upload(gpu, &mut self.buffer, instances, 0)?;
        let prefix = if self.outline_id == frame.outline_id() {
            self.copied
        } else {
            0
        };
        let glyphs = if outlines.is_empty() {
            base
        } else {
            upload(gpu, &mut self.curves, outlines, prefix)?
        };
        self.outline_id = frame.outline_id();
        self.copied = frame.persistent_bytes();
        self.push = Push {
            instances: base,
            outlines: glyphs,
            scale: [frame.scale(); 2],
            clip: [0.; 4],
            transform: frame.extent().map(|s| 2. / s as f32),
        };
        self.jobs.extend_from_slice(frame.batches());
        Ok(())
    }
    pub(crate) fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        extent: vk::Extent2D,
        image: vk::Image,
    ) -> Result<()> {
        if self.jobs.is_empty() {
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
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, target.pipeline);
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport::default()
                    .width(extent.width as f32)
                    .height(extent.height as f32)
                    .max_depth(1.)],
            );
            for batch in &self.jobs {
                self.push.clip = batch.bounds;
                d.cmd_push_constants(
                    cmd,
                    target.layout,
                    STAGES,
                    0,
                    bytemuck::bytes_of(&self.push),
                );
                let [x, y, width, height] = batch.clip;
                d.cmd_set_scissor(
                    cmd,
                    0,
                    &[vk::Rect2D {
                        offset: vk::Offset2D {
                            x: x as i32,
                            y: y as i32,
                        },
                        extent: vk::Extent2D { width, height },
                    }],
                );
                d.cmd_draw(cmd, 6, batch.range.len() as u32, 0, batch.range.start);
            }
            d.cmd_end_render_pass(cmd);
        }
        self.jobs.clear();
        Ok(())
    }
}
impl Target {
    fn create_pipeline(&mut self) -> Result<()> {
        let d = &self.device;
        unsafe {
            let ranges = [vk::PushConstantRange::default()
                .stage_flags(STAGES)
                .size(size_of::<Push>() as u32)];
            self.layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )?;
            let module = |bytes: &[u8]| -> Result<_> {
                let code = ash::util::read_spv(&mut std::io::Cursor::new(bytes))?;
                let m = d.create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&code),
                    None,
                )?;
                Ok(scopeguard::guard(m, |m| d.destroy_shader_module(m, None)))
            };
            let vert = module(render2d_gpu::VERTEX)?;
            let frag = module(render2d_gpu::FRAGMENT)?;
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .module(*vert)
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .name(c"vertex_main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .module(*frag)
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .name(c"fragment_main"),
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
            self.pipeline = d
                .create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
                .map_err(|(_, e)| e)?[0];
        }
        Ok(())
    }
}

// 前帧 fence 已完成。扩容时复制整个前缀，映射失败时保留原缓冲和原代次。
fn upload(gpu: &Gpu, slot: &mut Option<Buffer>, bytes: &[u8], prefix: usize) -> Result<u64> {
    let size = bytes.len() as u64;
    let replacement = if slot.as_ref().is_none_or(|old| old.size < size) {
        Some(Buffer::new(
            gpu,
            size.next_power_of_two(),
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            true,
        )?)
    } else {
        None
    };
    let start = if replacement.is_some() || prefix > bytes.len() {
        0
    } else {
        prefix
    };
    let buffer = replacement.as_ref().or(slot.as_ref()).unwrap();
    if start < bytes.len() {
        let ptr = buffer.map_upload()?.as_ptr();
        unsafe {
            ptr.add(start)
                .copy_from_nonoverlapping(bytes[start..].as_ptr(), bytes.len() - start);
            gpu.device.unmap_memory(buffer.memory);
        }
    }
    let address = buffer.address();
    if replacement.is_some() {
        *slot = replacement;
    }
    Ok(address)
}

#[cfg(all(test, feature = "standalone"))]
#[path = "overlay_test.rs"]
mod tests;
