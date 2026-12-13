//! 光追写七张 RR 输入图，Streamline 直接写测光和显示使用的 film。
use crate::{
    Error, Result,
    gpu::{Buffer, Gpu, Image, color_range, image_barrier},
};
use ash::{vk, vk::Handle};
use streamline::{Frame, FrameImages, Resource, Runtime};
const FORMATS: [vk::Format; 7] = [
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R32_SFLOAT,
    vk::Format::R32G32_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R32G32_SFLOAT,
];
const BINDINGS: [u32; 7] = [11, 12, 13, 14, 15, 16, 17];
pub(crate) enum Readback {
    Motion,
    Noisy,
}
impl Readback {
    pub fn bytes_per_pixel(&self) -> u64 {
        match self {
            Self::Motion => 16,
            Self::Noisy => 8,
        }
    }
}
pub(crate) struct Reconstruction {
    runtime: Runtime<'static>,
    targets: Option<Targets>,
    pub(crate) frame: Option<Frame>,
}
struct Targets {
    extent: vk::Extent2D,
    quality: streamline::Quality,
    input: vk::Extent2D,
    images: Vec<Image>,
    tags: FrameImages,
    initialized: bool,
}
impl Reconstruction {
    pub(crate) unsafe fn new(gpu: &Gpu, app: streamline::Application<'_>) -> Result<Self> {
        if gpu.owns_device() && !gpu.rr_capable {
            return Err(Error::InvalidInput("device does not support RR"));
        }
        let process = unsafe { streamline::Process::new(app, streamline::Hooking::Manual)? };
        let runtime = unsafe {
            process.attach_owned(streamline::Init {
                instance: gpu.instance.handle().as_raw(),
                physical_device: gpu.physical.as_raw(),
                device: gpu.device.handle().as_raw(),
                queue_family: gpu.queue_family,
                queue_index: 0,
            })?
        };
        Ok(Self {
            runtime,
            targets: None,
            frame: None,
        })
    }
    pub(crate) fn matches(&self, extent: vk::Extent2D, quality: streamline::Quality) -> bool {
        self.targets
            .as_ref()
            .is_some_and(|t| t.extent == extent && t.quality == quality)
    }
    fn targets(&self) -> Result<&Targets> {
        self.targets
            .as_ref()
            .ok_or(Error::InvalidInput("RR needs configuration"))
    }
    pub(crate) fn input(&self) -> Result<vk::Extent2D> {
        Ok(self.targets()?.input)
    }
    pub(crate) fn copy_readback(&self, gpu: &mut Gpu, dst: &Buffer, kind: Readback) -> Result<()> {
        match kind {
            Readback::Motion => self.copy_motion(gpu, dst),
            Readback::Noisy => self.copy_images(gpu, dst, [(0, 0)]),
        }
    }
    pub(crate) fn copy_motion(&self, gpu: &mut Gpu, dst: &Buffer) -> Result<()> {
        let n = u64::from(self.targets()?.input.width) * u64::from(self.targets()?.input.height);
        self.copy_images(gpu, dst, [(0, 2), (n * 8, 6)])
    }
    fn copy_images<const N: usize>(
        &self,
        gpu: &mut Gpu,
        dst: &Buffer,
        planes: [(u64, usize); N],
    ) -> Result<()> {
        let t = self.targets()?;
        if !t.initialized {
            return Err(Error::InvalidInput("no submitted RR guides"));
        }
        let transfer = vk::PipelineStageFlags::TRANSFER;
        let all = vk::PipelineStageFlags::ALL_COMMANDS;
        let rw = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
        gpu.record(|gpu, cmd| unsafe {
            for (offset, index) in planes {
                let image = &t.images[index];
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    (all, rw),
                    (transfer, vk::AccessFlags::TRANSFER_READ),
                );
                let region = vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(vk::Extent3D {
                        width: t.input.width,
                        height: t.input.height,
                        depth: 1,
                    });
                gpu.device.cmd_copy_image_to_buffer(
                    cmd,
                    image.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    dst.raw,
                    &[region],
                );
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                    (transfer, vk::AccessFlags::TRANSFER_READ),
                    (all, rw),
                );
            }
            gpu.device.cmd_pipeline_barrier(
                cmd,
                transfer,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::HOST_READ)],
                &[],
                &[],
            );
        })
    }

    pub(crate) fn configure(
        &mut self,
        gpu: &Gpu,
        set: vk::DescriptorSet,
        extent: vk::Extent2D,
        quality: streamline::Quality,
    ) -> Result<()> {
        self.frame = None;
        self.targets = None;
        let [width, height] = self
            .runtime
            .configure([extent.width, extent.height], quality)?;
        let input = vk::Extent2D { width, height };
        eprintln!(
            "DLSS RR {quality:?}: {width}x{height} -> {}x{}",
            extent.width, extent.height
        );
        let count = FORMATS.len();
        let mut images = Vec::with_capacity(count);
        let mut tags = [Resource::default(); 7];
        for (i, format) in FORMATS.into_iter().enumerate() {
            let mut usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
            if matches!(i, 0 | 2 | 6) {
                usage |= vk::ImageUsageFlags::TRANSFER_SRC;
            }
            let image = Image::new(gpu, input, format, usage)?;
            tags[i] = resource(&image, input, format, usage);
            images.push(image);
        }
        let infos: Vec<_> = images
            .iter()
            .map(|image| {
                vk::DescriptorImageInfo::default()
                    .image_view(image.view)
                    .image_layout(vk::ImageLayout::GENERAL)
            })
            .collect();
        let writes: Vec<_> = (0..count)
            .map(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(BINDINGS[i])
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(std::slice::from_ref(&infos[i]))
            })
            .collect();
        unsafe { gpu.device.update_descriptor_sets(&writes, &[]) };
        let [
            noisy,
            depth,
            motion,
            normal_roughness,
            diffuse_albedo,
            specular_albedo,
            specular_motion,
        ] = tags;
        self.targets = Some(Targets {
            extent,
            quality,
            input,
            images,
            initialized: false,
            tags: FrameImages {
                noisy,
                depth,
                motion,
                normal_roughness,
                diffuse_albedo,
                specular_albedo,
                specular_motion,
                ..Default::default()
            },
        });
        Ok(())
    }

    pub(crate) unsafe fn begin(
        &self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        extent: vk::Extent2D,
    ) -> Result<()> {
        let t = self.targets()?;
        if t.extent != extent || self.frame.is_none() {
            return Err(Error::InvalidInput("missing RR frame or stale extent"));
        }
        // 首次成功提交才接管布局；录制失败后可重新从 UNDEFINED 开始。
        if !t.initialized {
            let barriers: Vec<_> = t
                .images
                .iter()
                .map(|image| {
                    vk::ImageMemoryBarrier::default()
                        .image(image.raw)
                        .subresource_range(color_range())
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .old_layout(vk::ImageLayout::UNDEFINED)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .dst_access_mask(vk::AccessFlags::SHADER_WRITE)
                })
                .collect();
            unsafe {
                gpu.device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barriers,
                );
            }
        }
        // 每帧提交前已等上一帧 fence，SDK 对输入的读取已结束。
        Ok(())
    }

    pub(crate) fn submitted(&mut self) {
        if let Some(t) = &mut self.targets {
            t.initialized = true;
        }
    }

    pub(crate) unsafe fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        film: &Image,
    ) -> Result<()> {
        let mut frame = self
            .frame
            .take()
            .ok_or(Error::InvalidInput("missing RR frame"))?;
        let t = self.targets()?;
        frame.command = cmd.as_raw();
        frame.images = t.tags;
        frame.images.output = resource(
            film,
            t.extent,
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        );
        unsafe {
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                    .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE)],
                &[],
                &[],
            );
            if let Err(err) = self.runtime.evaluate(&frame) {
                self.targets = None;
                return Err(err.source.into());
            }
        }
        Ok(())
    }
}
fn resource(
    image: &Image,
    extent: vk::Extent2D,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
) -> Resource {
    Resource {
        image: image.raw.as_raw(),
        view: image.view.as_raw(),
        width: extent.width,
        height: extent.height,
        format: format.as_raw() as u32,
        layout: vk::ImageLayout::GENERAL.as_raw() as u32,
        usage: usage.as_raw(),
        ..Default::default()
    }
}
