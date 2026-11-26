//! 一帧只允许一个 submission 在途，优先展示清楚同步与累积。
#![allow(unsafe_op_in_unsafe_fn)]

use crate::error::Error;
use crate::{
    Result,
    gpu::{self, Buffer, Gpu, Image, image_barrier},
    raytracing::{RtPipeline, RtScene},
    scene,
};
use ash::vk;
use std::{io::Write, path::Path, rc::Rc, sync::Arc};
use winit::{dpi::PhysicalSize, window::Window};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    frame: [u32; 4],
    light_emission: [f32; 4],
    camera_origin: [f32; 4],
    camera_forward: [f32; 4],
    camera_right: [f32; 4],
    camera_up: [f32; 4],
    light_corner: [f32; 4],
    light_u: [f32; 4],
    light_v: [f32; 4],
}

struct Film {
    hdr: Image,
    display: Image,
    extent: vk::Extent2D,
}

impl Film {
    fn new(gpu: &Rc<Gpu>, extent: vk::Extent2D) -> Result<Self> {
        let hdr = Image::new(
            gpu,
            extent,
            vk::Format::R32G32B32A32_SFLOAT,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        let display = Image::new(
            gpu,
            extent,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        gpu.immediate(|cmd| unsafe {
            for image in [hdr.raw, display.raw] {
                image_barrier(
                    gpu,
                    cmd,
                    image,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::GENERAL,
                    (
                        vk::PipelineStageFlags::TOP_OF_PIPE,
                        vk::AccessFlags::empty(),
                    ),
                    (
                        vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                        vk::AccessFlags::SHADER_WRITE,
                    ),
                );
            }
        })?;
        Ok(Self {
            hdr,
            display,
            extent,
        })
    }
}

struct Swapchain {
    gpu: Rc<Gpu>,
    raw: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    // 每个 swapchain image 一个呈现信号量；重新 acquire 该 image 后才复用。
    finished: Vec<vk::Semaphore>,
    extent: vk::Extent2D,
}

impl Swapchain {
    fn new(gpu: &Rc<Gpu>, size: PhysicalSize<u32>) -> Result<Self> {
        unsafe {
            let caps = gpu
                .surface_api
                .get_physical_device_surface_capabilities(gpu.physical, gpu.surface)?;
            if !caps
                .supported_usage_flags
                .contains(vk::ImageUsageFlags::TRANSFER_DST)
            {
                return Err(Error::NoTransfer);
            }
            let formats = gpu
                .surface_api
                .get_physical_device_surface_formats(gpu.physical, gpu.surface)?;
            // shader 已编码 sRGB；选 UNORM swapchain，blit 不再进行一次 sRGB 编码。
            let format = formats
                .into_iter()
                .find(|f| {
                    matches!(
                        f.format,
                        vk::Format::B8G8R8A8_UNORM | vk::Format::R8G8B8A8_UNORM
                    ) && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                })
                .ok_or(Error::NoSurfaceFormat)?;
            let format_props = gpu
                .instance
                .get_physical_device_format_properties(gpu.physical, format.format);
            if !format_props
                .optimal_tiling_features
                .contains(vk::FormatFeatureFlags::BLIT_DST)
            {
                return Err(Error::NoBlit);
            }
            let extent = if caps.current_extent.width != u32::MAX {
                caps.current_extent
            } else {
                vk::Extent2D {
                    width: size
                        .width
                        .clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                    height: size
                        .height
                        .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
                }
            };
            let mut count = caps.min_image_count + 1;
            if caps.max_image_count != 0 {
                count = count.min(caps.max_image_count);
            }
            let alpha = [
                vk::CompositeAlphaFlagsKHR::OPAQUE,
                vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
                vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
                vk::CompositeAlphaFlagsKHR::INHERIT,
            ]
            .into_iter()
            .find(|a| caps.supported_composite_alpha.contains(*a))
            .ok_or(Error::NoAlpha)?;
            let raw = gpu.swapchain_api.create_swapchain(
                &vk::SwapchainCreateInfoKHR::default()
                    .surface(gpu.surface)
                    .min_image_count(count)
                    .image_format(format.format)
                    .image_color_space(format.color_space)
                    .image_extent(extent)
                    .image_array_layers(1)
                    .image_usage(vk::ImageUsageFlags::TRANSFER_DST)
                    .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .pre_transform(caps.current_transform)
                    .composite_alpha(alpha)
                    .present_mode(vk::PresentModeKHR::FIFO)
                    .clipped(true),
                None,
            )?;
            let mut swapchain = Self {
                gpu: gpu.clone(),
                raw,
                images: Vec::new(),
                finished: Vec::new(),
                extent,
            };
            swapchain.images = gpu.swapchain_api.get_swapchain_images(raw)?;
            for _ in &swapchain.images {
                swapchain.finished.push(
                    gpu.device
                        .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?,
                );
            }
            Ok(swapchain)
        }
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        unsafe {
            for &semaphore in &self.finished {
                self.gpu.device.destroy_semaphore(semaphore, None);
            }
            self.gpu.swapchain_api.destroy_swapchain(self.raw, None);
        }
    }
}

fn create_render_targets(
    gpu: &Rc<Gpu>,
    size: PhysicalSize<u32>,
    windowed: bool,
) -> Result<(Film, Option<Swapchain>)> {
    if windowed {
        let swapchain = Swapchain::new(gpu, size)?;
        let film = Film::new(gpu, swapchain.extent)?;
        return Ok((film, Some(swapchain)));
    }
    let extent = vk::Extent2D {
        width: size.width,
        height: size.height,
    };
    Ok((Film::new(gpu, extent)?, None))
}

pub struct Renderer {
    pub gpu: Rc<Gpu>,
    pub window: Option<Arc<Window>>,
    scene: RtScene,
    pipeline: RtPipeline,
    params: Buffer,
    film: Film,
    swapchain: Option<Swapchain>,
    command: vk::CommandBuffer,
    fence: vk::Fence,
    acquired: vk::Semaphore,
    pub spp: u64,
    seed: u32,
    max_bounces: u32,
    minimized: bool,
}

impl Renderer {
    pub fn new(
        window: Option<Arc<Window>>,
        size: PhysicalSize<u32>,
        max_bounces: u32,
        validate: bool,
        seed: u32,
        sampler: crate::Sampler,
        integrator: crate::Integrator,
    ) -> Result<Self> {
        let gpu = Gpu::new(window.clone(), validate)?;
        for (format, required) in [
            (
                vk::Format::R32G32B32A32_SFLOAT,
                vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::TRANSFER_SRC,
            ),
            (
                vk::Format::R8G8B8A8_UNORM,
                vk::FormatFeatureFlags::STORAGE_IMAGE
                    | vk::FormatFeatureFlags::TRANSFER_SRC
                    | vk::FormatFeatureFlags::BLIT_SRC
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
            ),
        ] {
            let props = unsafe {
                gpu.instance
                    .get_physical_device_format_properties(gpu.physical, format)
            };
            if !props.optimal_tiling_features.contains(required) {
                return Err(Error::ImageFormat(format));
            }
        }
        let scene = RtScene::new(&gpu)?;

        let params = Buffer::new(
            &gpu,
            std::mem::size_of::<Params>() as u64,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            true,
        )?;
        let (film, swapchain) = create_render_targets(&gpu, size, window.is_some())?;
        let pipeline = RtPipeline::new(&gpu, sampler, integrator)?;
        pipeline.bind_resources(&scene, &params, film.hdr.view, film.display.view);
        let mut renderer = Self {
            gpu,
            window,
            scene,
            pipeline,
            params,
            film,
            swapchain,
            command: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            acquired: vk::Semaphore::null(),
            spp: 0,
            seed,
            max_bounces,
            minimized: false,
        };
        renderer.command = renderer.gpu.commands()?;
        unsafe {
            renderer.fence = renderer.gpu.device.create_fence(
                &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                None,
            )?;
            renderer.acquired = renderer
                .gpu
                .device
                .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
        }
        Ok(renderer)
    }

    pub fn is_minimized(&self) -> bool {
        self.minimized
    }

    pub fn wait_for_frame(&self) -> Result<()> {
        unsafe {
            self.gpu
                .device
                .wait_for_fences(&[self.fence], true, u64::MAX)?;
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        self.spp = 0;
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        self.minimized = size.width == 0 || size.height == 0;
        if self.minimized {
            return Ok(());
        }
        unsafe {
            self.gpu.device.device_wait_idle()?;
        }
        // 先移除旧 swapchain，避免在同一 surface 上留两个未 retired 的 swapchain。
        self.swapchain = None;
        (self.film, self.swapchain) =
            create_render_targets(&self.gpu, size, self.window.is_some())?;
        self.pipeline.bind_resources(
            &self.scene,
            &self.params,
            self.film.hdr.view,
            self.film.display.view,
        );
        self.reset();
        Ok(())
    }

    pub fn render(&mut self) -> Result<bool> {
        if self.minimized {
            return Ok(false);
        }
        let next_spp = self.spp.checked_add(1).ok_or(Error::SampleOverflow)?;
        unsafe {
            self.gpu
                .device
                .wait_for_fences(&[self.fence], true, u64::MAX)?;
            let mut recreate = false;
            let image_index = if let Some(swapchain) = &self.swapchain {
                match self.gpu.swapchain_api.acquire_next_image(
                    swapchain.raw,
                    u64::MAX,
                    self.acquired,
                    vk::Fence::null(),
                ) {
                    Ok((index, suboptimal)) => {
                        recreate = suboptimal;
                        Some((swapchain, index as usize))
                    }
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                        self.resize(
                            self.window
                                .as_ref()
                                .ok_or(Error::MissingWindow)?
                                .inner_size(),
                        )?;
                        return Ok(false);
                    }
                    Err(error) => return Err(error.into()),
                }
            } else {
                None
            };

            let v4 = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
            let params = Params {
                frame: [
                    self.spp as u32,
                    self.max_bounces,
                    (self.spp >> 32) as u32,
                    self.seed,
                ],
                light_emission: scene::LIGHT_EMISSION,
                camera_origin: v4(scene::CAMERA_ORIGIN),
                camera_forward: v4(scene::CAMERA_FORWARD),
                camera_right: v4(scene::CAMERA_RIGHT),
                camera_up: v4(scene::CAMERA_UP),
                light_corner: v4(scene::LIGHT_CORNER),
                light_u: v4(scene::LIGHT_EDGE_U),
                light_v: v4(scene::LIGHT_EDGE_V),
            };
            // 等 fence 后才修改唯一的 UBO，不会覆盖 GPU 正在读取的参数。
            self.params.write(bytemuck::bytes_of(&params))?;
            let gpu = &self.gpu;
            let cmd = self.command;
            gpu.device
                .reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            gpu.device.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;

            // 上一帧 HDR 写 → 本帧读写；上一帧 display transfer 读 → 本帧 shader 写。
            image_barrier(
                gpu,
                cmd,
                self.film.hdr.raw,
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::GENERAL,
                (
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::AccessFlags::SHADER_WRITE,
                ),
                (
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                ),
            );
            image_barrier(
                gpu,
                cmd,
                self.film.display.raw,
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::GENERAL,
                (
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                ),
                (
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::AccessFlags::SHADER_WRITE,
                ),
            );
            gpu.device.cmd_bind_pipeline(
                cmd,
                vk::PipelineBindPoint::RAY_TRACING_KHR,
                self.pipeline.raw,
            );
            gpu.device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::RAY_TRACING_KHR,
                self.pipeline.layout,
                0,
                &[self.pipeline.set],
                &[],
            );
            gpu.rt.cmd_trace_rays(
                cmd,
                &self.pipeline.raygen,
                &self.pipeline.miss,
                &self.pipeline.hit,
                &vk::StridedDeviceAddressRegionKHR::default(),
                self.film.extent.width,
                self.film.extent.height,
                1,
            );

            if let Some((swapchain, index)) = image_index {
                image_barrier(
                    gpu,
                    cmd,
                    self.film.display.raw,
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    (
                        vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                        vk::AccessFlags::SHADER_WRITE,
                    ),
                    (
                        vk::PipelineStageFlags::TRANSFER,
                        vk::AccessFlags::TRANSFER_READ,
                    ),
                );
                // 不需要旧屏幕内容，每帧允许从 UNDEFINED 开始转换。
                image_barrier(
                    gpu,
                    cmd,
                    swapchain.images[index],
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    // 与 acquire semaphore 的 wait stage 建立执行依赖；TOP_OF_PIPE 不足以保证这一点。
                    (vk::PipelineStageFlags::TRANSFER, vk::AccessFlags::empty()),
                    (
                        vk::PipelineStageFlags::TRANSFER,
                        vk::AccessFlags::TRANSFER_WRITE,
                    ),
                );
                let layers = vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1);
                let end = vk::Offset3D {
                    x: self.film.extent.width as i32,
                    y: self.film.extent.height as i32,
                    z: 1,
                };
                gpu.device.cmd_blit_image(
                    cmd,
                    self.film.display.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    swapchain.images[index],
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[vk::ImageBlit::default()
                        .src_subresource(layers)
                        .dst_subresource(layers)
                        .src_offsets([vk::Offset3D::default(), end])
                        .dst_offsets([vk::Offset3D::default(), end])],
                    vk::Filter::NEAREST,
                );
                image_barrier(
                    gpu,
                    cmd,
                    self.film.display.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                    (
                        vk::PipelineStageFlags::TRANSFER,
                        vk::AccessFlags::TRANSFER_READ,
                    ),
                    (
                        vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                        vk::AccessFlags::SHADER_WRITE,
                    ),
                );
                image_barrier(
                    gpu,
                    cmd,
                    swapchain.images[index],
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::PRESENT_SRC_KHR,
                    (
                        vk::PipelineStageFlags::TRANSFER,
                        vk::AccessFlags::TRANSFER_WRITE,
                    ),
                    (
                        vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                        vk::AccessFlags::empty(),
                    ),
                );
            }
            gpu.device.end_command_buffer(cmd)?;
            gpu.device.reset_fences(&[self.fence])?;
            let commands = [cmd];
            let waits = [self.acquired];
            let stages = [vk::PipelineStageFlags::TRANSFER];
            let finished = image_index.map(|(swapchain, index)| swapchain.finished[index]);
            let mut submission = vk::SubmitInfo::default().command_buffers(&commands);
            if image_index.is_some() {
                submission = submission
                    .wait_semaphores(&waits)
                    .wait_dst_stage_mask(&stages)
                    .signal_semaphores(finished.as_slice());
            }
            gpu.device
                .queue_submit(gpu.queue, &[submission], self.fence)?;
            self.spp = next_spp;

            if let Some((swapchain, index)) = image_index {
                self.window
                    .as_ref()
                    .ok_or(Error::MissingWindow)?
                    .pre_present_notify();
                let swaps = [swapchain.raw];
                let indices = [index as u32];
                match gpu.swapchain_api.queue_present(
                    gpu.queue,
                    &vk::PresentInfoKHR::default()
                        .wait_semaphores(finished.as_slice())
                        .swapchains(&swaps)
                        .image_indices(&indices),
                ) {
                    Ok(suboptimal) => recreate |= suboptimal,
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => recreate = true,
                    Err(error) => return Err(error.into()),
                }
            }
            if recreate {
                self.resize(
                    self.window
                        .as_ref()
                        .ok_or(Error::MissingWindow)?
                        .inner_size(),
                )?;
            }
        }
        Ok(true)
    }

    fn read_image(&self, image: &Image, bytes_per_pixel: u64) -> Result<Vec<u8>> {
        let gpu = &self.gpu;
        unsafe {
            gpu.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
        }
        let readback = Buffer::new(
            gpu,
            self.film.extent.width as u64 * self.film.extent.height as u64 * bytes_per_pixel,
            vk::BufferUsageFlags::TRANSFER_DST,
            true,
        )?;
        gpu.immediate(|cmd| unsafe {
            image_barrier(
                gpu,
                cmd,
                image.raw,
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                (
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::MEMORY_READ,
                ),
                (
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_READ,
                ),
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: self.film.extent.width,
                    height: self.film.extent.height,
                    depth: 1,
                });
            gpu.device.cmd_copy_image_to_buffer(
                cmd,
                image.raw,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                readback.raw,
                &[region],
            );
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
            image_barrier(
                gpu,
                cmd,
                image.raw,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::GENERAL,
                (
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_READ,
                ),
                (
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                ),
            );
        })?;
        readback.read()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if path.extension().is_some_and(|ext| ext == "pfm") {
            let hdr = self.read_image(&self.film.hdr, 16)?;
            let extent = self.film.extent;
            let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
            write!(file, "PF\n{} {}\n-1.0\n", extent.width, extent.height)?;
            for row in hdr.chunks_exact(extent.width as usize * 16).rev() {
                for pixel in row.chunks_exact(16) {
                    file.write_all(&pixel[..12])?;
                }
            }
            file.flush()?;
            return Ok(());
        }
        let rgba = self.read_image(&self.film.display, 4)?;
        let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
        write!(
            file,
            "P6\n{} {}\n255\n",
            self.film.extent.width, self.film.extent.height
        )?;
        for pixel in rgba.as_chunks::<4>().0 {
            file.write_all(&pixel[..3])?;
        }
        file.flush()?;
        println!("Saved {} ({} spp)", path.display(), self.spp);
        Ok(())
    }

    pub fn report(&self) -> Result<()> {
        let hdr = self.read_image(&self.film.hdr, 16)?;
        let mut sum = 0.0f64;
        let mut max = 0.0f32;
        for pixel in hdr.as_chunks::<16>().0 {
            for channel in pixel[..12].as_chunks::<4>().0 {
                let value = f32::from_le_bytes(*channel);
                if !value.is_finite() || value < 0.0 {
                    return Err(Error::InvalidRadiance);
                }
                sum += value as f64;
                max = max.max(value);
            }
        }
        let mean = sum / (self.film.extent.width as f64 * self.film.extent.height as f64 * 3.0);
        if mean <= 0.0 {
            return Err(Error::BlackImage);
        }
        println!(
            "{} spp, linear HDR mean={mean:.6}, max={max:.4}, validation errors={}",
            self.spp,
            gpu::VALIDATION_ERRORS.load(std::sync::atomic::Ordering::Relaxed)
        );
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
            self.gpu.device.destroy_fence(self.fence, None);
            self.gpu.device.destroy_semaphore(self.acquired, None);
            self.gpu
                .device
                .free_command_buffers(self.gpu.pool, &[self.command]);
        }
        // 所有资源都持有 Rc<Gpu>，最后一个子资源释放后才 destroy device。
    }
}
