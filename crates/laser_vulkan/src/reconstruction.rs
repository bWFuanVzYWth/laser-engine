//! 默认光追写七张 RR 输入图，辅助导引显式启用后再写两张；Streamline 直接写测光和显示使用的 film。
use crate::{
    Error, Result,
    gpu::{Buffer, Gpu, Image, color_range, image_barrier},
};
use ash::{vk, vk::Handle};
use streamline::{Frame, FrameImages, Resource, Runtime};
const FORMATS: [vk::Format; 9] = [
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R32_SFLOAT,
    vk::Format::R32G32_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R32G32_SFLOAT,
    vk::Format::R32G32B32A32_SFLOAT,
    vk::Format::R8_UNORM,
];
const BINDINGS: [u32; 9] = [11, 12, 13, 14, 15, 16, 17, 32, 33];
pub(crate) enum Readback {
    Motion,
    Auxiliary,
    Noisy,
}
impl Readback {
    pub fn bytes_per_pixel(&self) -> u64 {
        match self {
            Self::Motion => 16,
            Self::Auxiliary => 17,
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
    // 两条光路各占 uint4；首个 uint4 保存 jitter 和有效位。提交成功后才交换。
    history: Option<[Buffer; 2]>,
    write: usize,
    set: vk::DescriptorSet,
    tags: FrameImages,
    initialized: bool,
}
impl Reconstruction {
    pub(crate) unsafe fn new(gpu: &Gpu, app: streamline::Application<'_>) -> Result<Self> {
        if gpu.window.is_some() || gpu.owns_device() && !gpu.rr_capable {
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
    pub(crate) fn matches(
        &self,
        extent: vk::Extent2D,
        quality: streamline::Quality,
        auxiliary: bool,
    ) -> bool {
        self.targets.as_ref().is_some_and(|t| {
            t.extent == extent && t.quality == quality && t.history.is_some() == auxiliary
        })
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
            Readback::Auxiliary => self.copy_auxiliary(gpu, dst),
            Readback::Noisy => self.copy_images(gpu, dst, [(0, 0)]),
        }
    }
    pub(crate) fn copy_motion(&self, gpu: &mut Gpu, dst: &Buffer) -> Result<()> {
        let n = u64::from(self.targets()?.input.width) * u64::from(self.targets()?.input.height);
        self.copy_images(gpu, dst, [(0, 2), (n * 8, 6)])
    }
    pub(crate) fn copy_auxiliary(&self, gpu: &mut Gpu, dst: &Buffer) -> Result<()> {
        if self.targets()?.history.is_none() {
            return Err(Error::InvalidInput("RR auxiliary guides are disabled"));
        }
        let n = u64::from(self.targets()?.input.width) * u64::from(self.targets()?.input.height);
        self.copy_images(gpu, dst, [(0, 7), (n * 16, 8)])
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
        auxiliary: bool,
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
        let count = if auxiliary { 9 } else { 7 };
        let mut images = Vec::with_capacity(count);
        let mut tags = [Resource::default(); 9];
        for (i, format) in FORMATS.into_iter().take(count).enumerate() {
            let mut usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
            if matches!(i, 0 | 2 | 6 | 7 | 8) {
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
            reflected_albedo,
            _,
        ] = tags;
        let history = if auxiliary {
            let bytes = 16 + u64::from(width) * u64::from(height) * 32;
            let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST;
            Some([
                Buffer::new(gpu, bytes, usage, false)?,
                Buffer::new(gpu, bytes, usage, false)?,
            ])
        } else {
            None
        };
        self.targets = Some(Targets {
            extent,
            quality,
            input,
            images,
            history,
            write: 0,
            set,
            initialized: false,
            tags: FrameImages {
                noisy,
                depth,
                motion,
                normal_roughness,
                diffuse_albedo,
                specular_albedo,
                specular_motion,
                reflected_albedo,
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
        if let Some(history) = &t.history {
            let infos = [&history[1 - t.write], &history[t.write]].map(|buffer| {
                vk::DescriptorBufferInfo::default()
                    .buffer(buffer.raw)
                    .range(vk::WHOLE_SIZE)
            });
            let writes: [_; 2] = std::array::from_fn(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(t.set)
                    .dst_binding(34 + i as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(std::slice::from_ref(&infos[i]))
            });
            unsafe { gpu.device.update_descriptor_sets(&writes, &[]) };
        }
        // 首次成功提交才接管布局；录制失败后可重新从 UNDEFINED 开始。
        if !t.initialized {
            if let Some(history) = &t.history {
                unsafe {
                    for buffer in history {
                        gpu.device
                            .cmd_fill_buffer(cmd, buffer.raw, 0, vk::WHOLE_SIZE, 0);
                    }
                    gpu.device.cmd_pipeline_barrier(
                        cmd,
                        vk::PipelineStageFlags::TRANSFER,
                        vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                        vk::DependencyFlags::empty(),
                        &[vk::MemoryBarrier::default()
                            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                            .dst_access_mask(
                                vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                            )],
                        &[],
                        &[],
                    );
                }
            }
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
            if t.history.is_some() {
                t.write = 1 - t.write;
            }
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
            let mask = t.images.get(8).map(|image| {
                resource(
                    image,
                    t.input,
                    FORMATS[8],
                    vk::ImageUsageFlags::STORAGE
                        | vk::ImageUsageFlags::SAMPLED
                        | vk::ImageUsageFlags::TRANSFER_SRC,
                )
            });
            if let Err(err) = self.runtime.evaluate(&frame, mask.as_ref()) {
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
