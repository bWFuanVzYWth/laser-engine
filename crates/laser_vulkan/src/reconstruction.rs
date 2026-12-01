//! 同一提交内把 raygen 的平面缓冲交给 Streamline，然后将结果写回显示使用的线性 film。
use crate::{
    Error, Result,
    gpu::{Buffer, Gpu, Image, image_barrier},
};
use ash::{vk, vk::Handle};
use streamline::{Frame, FrameImages, Resource, Runtime};
const FORMATS: [vk::Format; 8] = [
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R32_SFLOAT,
    vk::Format::R32G32_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
    vk::Format::R32G32_SFLOAT,
    vk::Format::R16G16B16A16_SFLOAT,
];
// raygen 按每像素 13 个 u32 的七个连续平面输出，各起点按 8 B 对齐。
const WORDS: [u64; 7] = [2, 1, 2, 2, 2, 2, 2];
pub(crate) struct Reconstruction {
    runtime: Runtime<'static>,
    targets: Option<Targets>,
    pub(crate) frame: Option<Frame>,
}
struct Targets {
    extent: vk::Extent2D,
    quality: streamline::Quality,
    input: vk::Extent2D,
    planes: Buffer,
    images: Vec<Image>,
    tags: FrameImages,
    stride: u64,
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
    pub(crate) fn matches(&self, extent: vk::Extent2D, quality: streamline::Quality) -> bool {
        self.targets
            .as_ref()
            .is_some_and(|t| t.extent == extent && t.quality == quality)
    }
    pub(crate) fn input(&self) -> vk::Extent2D {
        self.targets.as_ref().unwrap().input
    }
    pub(crate) fn copy_motion(&self, gpu: &mut Gpu, dst: &Buffer) -> Result<()> {
        let t = self
            .targets
            .as_ref()
            .ok_or(Error::InvalidInput("missing RR targets"))?;
        let src = t.planes.raw;
        let bytes = u64::from(t.input.width) * u64::from(t.input.height) * 8;
        let regions = [3, 11].map(|plane| {
            vk::BufferCopy::default()
                .src_offset(plane * t.stride * 4)
                .dst_offset(if plane == 3 { 0 } else { bytes })
                .size(bytes)
        });
        gpu.record(|gpu, cmd| unsafe {
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ)],
                &[],
                &[],
            );
            gpu.device.cmd_copy_buffer(cmd, src, dst.raw, &regions);
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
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

    pub(crate) fn address(&self) -> u64 {
        self.targets.as_ref().unwrap().planes.address()
    }
    pub(crate) fn configure(
        &mut self,
        gpu: &mut Gpu,
        extent: vk::Extent2D,
        quality: streamline::Quality,
    ) -> Result<()> {
        let size = [extent.width, extent.height];
        self.targets = None;
        let [width, height] = self.runtime.configure(size, quality)?;
        let input = vk::Extent2D { width, height };
        let stride = (u64::from(width) * u64::from(height)).next_multiple_of(2);
        if stride * 13 > u32::MAX as u64 {
            return Err(Error::InvalidInput(
                "RR guide planes exceed shader address range",
            ));
        }
        eprintln!(
            "DLSS RR {quality:?}: {width}x{height} -> {}x{}",
            extent.width, extent.height
        );
        let planes = Buffer::new(
            gpu,
            52 * stride,
            vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS
                | vk::BufferUsageFlags::TRANSFER_SRC,
            false,
        )?;
        let mut images = Vec::new();
        let mut resources = [Resource::default(); 8];
        for (i, format) in FORMATS.into_iter().enumerate() {
            let usage = vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::TRANSFER_SRC;
            let image_extent = if i == 7 { extent } else { input };
            let image = Image::new(gpu, image_extent, format, usage)?;
            resources[i] = Resource {
                image: image.raw.as_raw(),
                view: image.view.as_raw(),
                width: image_extent.width,
                height: image_extent.height,
                format: format.as_raw() as u32,
                layout: vk::ImageLayout::GENERAL.as_raw() as u32,
                usage: usage.as_raw(),
                ..Default::default()
            };
            images.push(image);
        }
        let [
            noisy,
            depth,
            motion,
            normal_roughness,
            diffuse_albedo,
            specular_albedo,
            specular_motion,
            output,
        ] = resources;
        let tags = FrameImages {
            noisy,
            depth,
            motion,
            normal_roughness,
            diffuse_albedo,
            specular_albedo,
            specular_motion,
            output,
            ..Default::default()
        };
        self.targets = Some(Targets {
            extent,
            quality,
            input,
            planes,
            images,
            tags,
            stride,
        });
        Ok(())
    }
    pub(crate) unsafe fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        film: vk::Image,
    ) -> Result<()> {
        let mut frame = self
            .frame
            .take()
            .ok_or(Error::InvalidInput("missing RR frame"))?;
        let t = self
            .targets
            .as_ref()
            .ok_or(Error::InvalidInput("RR needs reconfiguration"))?;
        let sub = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let extent = vk::Extent3D {
            width: t.input.width,
            height: t.input.height,
            depth: 1,
        };
        let all = vk::PipelineStageFlags::ALL_COMMANDS;
        let transfer = vk::PipelineStageFlags::TRANSFER;
        let readwrite = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
        let general = vk::ImageLayout::GENERAL;
        unsafe {
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ);
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                transfer,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
            let mut offset = 0;
            for (image, words) in t.images.iter().zip(WORDS) {
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    (all, readwrite),
                    (transfer, vk::AccessFlags::TRANSFER_WRITE),
                );
                let region = vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_subresource(sub)
                    .image_extent(extent);
                gpu.device.cmd_copy_buffer_to_image(
                    cmd,
                    t.planes.raw,
                    image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
                offset += 4 * t.stride * words;
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    general,
                    (transfer, vk::AccessFlags::TRANSFER_WRITE),
                    (all, readwrite),
                );
            }
            let output = t.images[7].raw;
            image_barrier(
                gpu,
                cmd,
                output,
                vk::ImageLayout::UNDEFINED,
                general,
                (all, readwrite),
                (all, readwrite),
            );
            frame.command = cmd.as_raw();
            frame.images = t.tags;
            if let Err(err) = self.runtime.evaluate(&frame, None) {
                // 丢弃整个未提交的命令缓冲。前一次提交已完成，允许在下一帧重配资源。
                self.targets = None;
                return Err(err.source.into());
            }
            image_barrier(
                gpu,
                cmd,
                output,
                general,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                (all, readwrite),
                (transfer, vk::AccessFlags::TRANSFER_READ),
            );
            image_barrier(
                gpu,
                cmd,
                film,
                general,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                (all, readwrite),
                (transfer, vk::AccessFlags::TRANSFER_WRITE),
            );
            let end = vk::Offset3D {
                x: t.extent.width as i32,
                y: t.extent.height as i32,
                z: 1,
            };
            // RR 使用左上原点，film 和 Minecraft 附件使用左下原点。
            let blit = vk::ImageBlit::default()
                .src_subresource(sub)
                .dst_subresource(sub)
                .src_offsets([vk::Offset3D::default(), end])
                .dst_offsets([
                    vk::Offset3D {
                        x: 0,
                        y: end.y,
                        z: 0,
                    },
                    vk::Offset3D {
                        x: end.x,
                        y: 0,
                        z: 1,
                    },
                ]);
            gpu.device.cmd_blit_image(
                cmd,
                output,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                film,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[blit],
                vk::Filter::NEAREST,
            );
            image_barrier(
                gpu,
                cmd,
                film,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                general,
                (transfer, vk::AccessFlags::TRANSFER_WRITE),
                (all, readwrite),
            );
        }
        Ok(())
    }
}
