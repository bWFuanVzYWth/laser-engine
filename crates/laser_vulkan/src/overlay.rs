//! 在显示变换后叠加 egui，避免 UI 进入曝光、辉光和重建历史。
use crate::{Result, gpu::Gpu};
use ash::vk;
use egui::{ClippedPrimitive, TextureId, TexturesDelta};
use egui_ash_renderer::{RenderMode, Renderer, allocator::DefaultAllocator};

struct Target {
    device: ash::Device,
    pass: vk::RenderPass,
    framebuffer: vk::Framebuffer,
}
impl Target {
    fn detach(&mut self) {
        unsafe {
            self.device
                .destroy_framebuffer(std::mem::take(&mut self.framebuffer), None);
        }
    }
}
impl Drop for Target {
    fn drop(&mut self) {
        self.detach();
        unsafe {
            self.device.destroy_render_pass(self.pass, None);
        }
    }
}

/// 唯一设备会话拥有队列、命令池和显示图像。先释放绘制管线，再释放目标。
pub(crate) struct Overlay {
    painter: Renderer<DefaultAllocator>,
    target: Target,
    deferred: Vec<TextureId>,
    jobs: Vec<ClippedPrimitive>,
    scale: f32,
}
impl Overlay {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        let attachment = [vk::AttachmentDescription::default()
            .format(vk::Format::R8G8B8A8_UNORM)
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
                .src_stage_mask(vk::PipelineStageFlags::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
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
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_WRITE),
        ];
        let info = vk::RenderPassCreateInfo::default()
            .attachments(&attachment)
            .subpasses(&subpass)
            .dependencies(&dependencies);
        let pass = unsafe { gpu.device.create_render_pass(&info, None)? };
        let target = Target {
            device: gpu.device.clone(),
            pass,
            framebuffer: vk::Framebuffer::null(),
        };
        let painter = Renderer::with_default_allocator(
            &gpu.instance,
            gpu.physical,
            gpu.device.clone(),
            RenderMode::RenderPass(pass),
            Default::default(),
        )?;
        Ok(Self {
            target,
            painter,
            deferred: Vec::new(),
            jobs: Vec::new(),
            scale: 1.,
        })
    }
    pub(crate) fn detach(&mut self) {
        self.target.detach();
        self.jobs.clear();
    }
    pub(crate) fn update(
        &mut self,
        gpu: &Gpu,
        scale: f32,
        delta: &mut TexturesDelta,
        jobs: Vec<ClippedPrimitive>,
    ) -> Result<()> {
        self.jobs.clear();
        for id in self.deferred.drain(..) {
            self.painter.free_texture(id)?;
        }
        self.deferred.extend(delta.free.drain());
        for (id, changes) in delta.set.drain() {
            for change in changes {
                self.painter.set_texture(gpu.queue, gpu.pool, id, &change)?;
            }
        }

        self.scale = scale;
        self.jobs = jobs;
        Ok(())
    }
    pub(crate) fn record(
        &mut self,
        cmd: vk::CommandBuffer,
        extent: vk::Extent2D,
        view: vk::ImageView,
    ) -> Result<()> {
        if self.jobs.is_empty() {
            return Ok(());
        }
        let target = &mut self.target;
        if target.framebuffer == vk::Framebuffer::null() {
            let attachments = [view];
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
        let result = self.painter.cmd_draw(cmd, extent, self.scale, &self.jobs);
        unsafe {
            target.device.cmd_end_render_pass(cmd);
        }
        self.jobs.clear();
        Ok(result?)
    }
}
