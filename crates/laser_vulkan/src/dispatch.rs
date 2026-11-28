//! 同一时间最多保留一次在途帧提交。
#![allow(unsafe_op_in_unsafe_fn)]

use crate::error::Error;
use crate::{
    RayProgram, Result, TriangleScene,
    gpu::{Buffer, Gpu, Image, image_barrier},
    raytracing::{RtPipeline, RtScene},
};
use ash::{vk, vk::Handle};
use std::{rc::Rc, sync::Arc};
use winit::{dpi::PhysicalSize, window::Window};

#[derive(Clone, Copy)]
struct HostImages {
    color: vk::Image,
    atlas: vk::ImageView,
    depth_clear: Option<(vk::Image, f32)>,
}

struct Film {
    hdr: Image,
    display: Option<Image>,
    extent: vk::Extent2D,
}

impl Film {
    fn new(gpu: &Rc<Gpu>, extent: vk::Extent2D, use_display: bool) -> Result<Self> {
        let hdr = Image::new(
            gpu,
            extent,
            vk::Format::R32G32B32A32_SFLOAT,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        let display = use_display
            .then(|| {
                Image::new(
                    gpu,
                    extent,
                    vk::Format::R8G8B8A8_UNORM,
                    vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC,
                )
            })
            .transpose()?;
        gpu.immediate(|cmd| unsafe {
            for image in std::iter::once(hdr.raw).chain(display.as_ref().map(|d| d.raw)) {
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
                        vk::PipelineStageFlags::ALL_COMMANDS,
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
    use_display: bool,
) -> Result<(Film, Option<Swapchain>)> {
    if windowed {
        let swapchain = Swapchain::new(gpu, size)?;
        let film = Film::new(gpu, swapchain.extent, true)?;
        return Ok((film, Some(swapchain)));
    }
    let extent = vk::Extent2D {
        width: size.width,
        height: size.height,
    };
    Ok((Film::new(gpu, extent, use_display)?, None))
}

/// 提交结果，用于通知调用方图像内容是否有效。
pub enum FrameStatus {
    Submitted,
    Skipped,
    TargetsRecreated,
}

/// 管理光追与可选的图像转换、呈现和回读所需的 Vulkan 资源。
pub struct RayDispatch {
    gpu: Rc<Gpu>,
    window: Option<Arc<Window>>,
    scene: RtScene,
    pipeline: RtPipeline,
    params: Buffer,
    film: Film,
    swapchain: Option<Swapchain>,
    command: vk::CommandBuffer,
    fence: vk::Fence,
    acquired: vk::Semaphore,
    display_group: Option<[std::num::NonZeroU32; 2]>,
    opaque: bool,
    minimized: bool,
}

impl RayDispatch {
    /// 初始化渐进式光线追踪，传入窗口时启用交换链呈现。
    pub fn new(
        window: Option<Arc<Window>>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        program: RayProgram<'_>,
        uniform_bytes: usize,
        display_program: Option<crate::DisplayProgram<'_>>,
    ) -> Result<Self> {
        let count = u32::try_from(scene_data.triangles.len())
            .map_err(|_| Error::InvalidInput("too many triangles"))?;
        let instance = crate::TriangleInstance {
            triangles: 0..count,
            transform: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.],
        };
        Self::new_instanced(
            window,
            size,
            validate,
            scene_data,
            &[instance],
            program,
            None,
            uniform_bytes,
            display_program,
        )
    }

    /// 按传入顺序建立实例，每个实例拥有独立 BLAS，可选 any-hit 处理覆盖率。
    pub fn new_instanced(
        window: Option<Arc<Window>>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: RayProgram<'_>,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        display_program: Option<crate::DisplayProgram<'_>>,
    ) -> Result<Self> {
        let gpu = Gpu::new(
            window.clone(),
            validate,
            program.debug_info || display_program.is_some_and(|shader| shader.debug_info),
        )?;
        Self::with_gpu(
            gpu,
            window,
            size,
            scene_data,
            instances,
            program,
            any_hit,
            uniform_bytes,
            display_program,
        )
    }

    /// 在宿主设备上创建离屏光追管线与私有命令池。
    /// # Safety
    /// 句柄必须来自启用 BDA、AS 和 RT pipeline 的同一设备，宿主须保持其存活并串行提交同一队列。
    pub unsafe fn new_borrowed(
        host: crate::BorrowedDevice,
        size: PhysicalSize<u32>,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: RayProgram<'_>,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        display_program: crate::DisplayProgram<'_>,
    ) -> Result<Self> {
        let gpu = unsafe { Gpu::borrow(host) }?;
        Self::with_gpu(
            gpu,
            None,
            size,
            scene_data,
            instances,
            program,
            any_hit,
            uniform_bytes,
            Some(display_program),
        )
    }

    fn with_gpu(
        gpu: Rc<Gpu>,
        window: Option<Arc<Window>>,
        size: PhysicalSize<u32>,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: RayProgram<'_>,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        display_program: Option<crate::DisplayProgram<'_>>,
    ) -> Result<Self> {
        if size.width == 0 || size.height == 0 {
            return Err(Error::InvalidInput("empty initial render extent"));
        }
        if uniform_bytes == 0 {
            return Err(Error::InvalidInput("empty uniform block"));
        }
        let use_display = display_program.is_some();
        if window.is_some() && !use_display {
            return Err(Error::InvalidInput(
                "window presentation requires a display shader",
            ));
        }
        let mut display_features =
            vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::TRANSFER_SRC;
        if window.is_some() {
            display_features |= vk::FormatFeatureFlags::BLIT_SRC;
        }
        for (format, required) in [
            (
                vk::Format::R32G32B32A32_SFLOAT,
                vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::TRANSFER_SRC,
            ),
            (vk::Format::R8G8B8A8_UNORM, display_features),
        ] {
            if format == vk::Format::R8G8B8A8_UNORM && !use_display {
                continue;
            }
            let props = unsafe {
                gpu.instance
                    .get_physical_device_format_properties(gpu.physical, format)
            };
            if !props.optimal_tiling_features.contains(required) {
                return Err(Error::ImageFormat(format));
            }
        }
        let scene = RtScene::new(&gpu, scene_data, instances, any_hit.is_none())?;

        let params = Buffer::new(
            &gpu,
            uniform_bytes as u64,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            true,
        )?;
        let (film, swapchain) = create_render_targets(&gpu, size, window.is_some(), use_display)?;
        let pipeline = RtPipeline::new(&gpu, &program, any_hit, display_program)?;
        pipeline.bind_resources(
            &scene,
            &params,
            film.hdr.view,
            film.display.as_ref().map(|d| d.view),
        );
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
            display_group: display_program.map(|shader| shader.workgroup),
            opaque: any_hit.is_none(),
            minimized: false,
        };
        renderer.command = renderer.gpu.commands()?;
        unsafe {
            renderer.fence = renderer.gpu.device.create_fence(
                &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                None,
            )?;
            if renderer.swapchain.is_some() {
                renderer.acquired = renderer
                    .gpu
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)?;
            }
        }
        Ok(renderer)
    }

    /// 替换实例与三角形，保留已有设备、着色器与输出图像。
    pub fn replace_scene(
        &mut self,
        data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
    ) -> Result<()> {
        self.wait_for_frame()?;
        let scene = RtScene::new(&self.gpu, data, instances, self.opaque)?;
        self.pipeline.bind_resources(
            &scene,
            &self.params,
            self.film.hdr.view,
            self.film.display.as_ref().map(|d| d.view),
        );
        self.scene = scene;
        Ok(())
    }

    /// 返回渲染器是否因窗口尺寸为零而暂停绘制。
    pub fn is_minimized(&self) -> bool {
        self.minimized
    }

    /// 等待上一帧的 GPU 工作完成。
    pub fn wait_for_frame(&self) -> Result<()> {
        unsafe {
            self.gpu
                .device
                .wait_for_fences(&[self.fence], true, u64::MAX)?;
        }
        Ok(())
    }

    /// 调整渲染目标尺寸，零尺寸时暂停绘制。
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
        (self.film, self.swapchain) = create_render_targets(
            &self.gpu,
            size,
            self.window.is_some(),
            self.film.display.is_some(),
        )?;
        self.pipeline.bind_resources(
            &self.scene,
            &self.params,
            self.film.hdr.view,
            self.film.display.as_ref().map(|d| d.view),
        );
        Ok(())
    }

    /// 使用本帧的 uniform 字节提交渲染，返回是否已绘制。
    pub fn submit(&mut self, uniforms: &[u8]) -> Result<FrameStatus> {
        self.submit_frame(uniforms, None)
    }

    /// 使用宿主图集采样，在同一队列上把显示结果复制到宿主 RGBA8 颜色附件。
    /// # Safety
    /// 颜色附件须支持 TRANSFER_DST 且尺寸与 film 一致。图集视图须支持 sampled image。
    /// 两个资源须在 GENERAL 布局并存活至本次提交完成，调用前宿主须提交先行的绘制命令。
    pub unsafe fn submit_to_image(
        &mut self,
        uniforms: &[u8],
        target: u64,
        atlas_view: u64,
    ) -> Result<FrameStatus> {
        unsafe { self.submit_to_image_with_depth(uniforms, target, atlas_view, None) }
    }

    /// 将显示结果复制到宿主附件，并按需清除宿主深度。
    /// # Safety
    /// 颜色和图集须满足 submit_to_image 的契约。深度图像须在 GENERAL 布局、
    /// 支持 TRANSFER_DST，并且在提交完成前保持有效。
    pub unsafe fn submit_to_image_with_depth(
        &mut self,
        uniforms: &[u8],
        target: u64,
        atlas_view: u64,
        depth: Option<(u64, f32)>,
    ) -> Result<FrameStatus> {
        if depth.is_some_and(|(image, value)| image == 0 || !(0.0..=1.0).contains(&value)) {
            return Err(Error::InvalidInput("invalid host depth clear"));
        }
        if target == 0 || atlas_view == 0 || self.display_group.is_none() {
            return Err(Error::InvalidInput("missing host images"));
        }
        self.submit_frame(
            uniforms,
            Some(HostImages {
                color: vk::Image::from_raw(target),
                atlas: vk::ImageView::from_raw(atlas_view),
                depth_clear: depth.map(|(image, value)| (vk::Image::from_raw(image), value)),
            }),
        )
    }

    fn submit_frame(&mut self, uniforms: &[u8], host: Option<HostImages>) -> Result<FrameStatus> {
        if self.minimized {
            return Ok(FrameStatus::Skipped);
        }
        unsafe {
            self.gpu
                .device
                .wait_for_fences(&[self.fence], true, u64::MAX)?;
            if uniforms.len() as u64 != self.params.size {
                return Err(Error::InvalidInput("uniform block size changed"));
            }
            self.params.write(uniforms)?;
            if let Some(images) = host {
                let images = [vk::DescriptorImageInfo::default()
                    .image_view(images.atlas)
                    .image_layout(vk::ImageLayout::GENERAL)];
                self.gpu.device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(self.pipeline.set)
                        .dst_binding(6)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&images)],
                    &[],
                );
            }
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
                        return Ok(FrameStatus::TargetsRecreated);
                    }
                    Err(error) => return Err(error.into()),
                }
            } else {
                None
            };

            let gpu = &self.gpu;
            let cmd = self.command;
            gpu.device
                .reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            gpu.device.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;

            if host.is_some() {
                // 宿主可能刚上传动态图集，先让同队列的写入对光追采样可见。
                let atlas = vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ);
                gpu.device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::DependencyFlags::empty(),
                    &[atlas],
                    &[],
                    &[],
                );
            }

            // 等待上一帧光追写入和显示转换读取 HDR 后再累积。
            image_barrier(
                gpu,
                cmd,
                self.film.hdr.raw,
                vk::ImageLayout::GENERAL,
                vk::ImageLayout::GENERAL,
                (
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR
                        | vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::SHADER_READ,
                ),
                (
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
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
                let display = self
                    .film
                    .display
                    .as_ref()
                    .expect("windowed film has a display image");
                self.record_display(cmd, display);
                image_barrier(
                    gpu,
                    cmd,
                    display.raw,
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    (
                        vk::PipelineStageFlags::COMPUTE_SHADER,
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
                    display.raw,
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
                    display.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                    (
                        vk::PipelineStageFlags::TRANSFER,
                        vk::AccessFlags::TRANSFER_READ,
                    ),
                    (
                        vk::PipelineStageFlags::COMPUTE_SHADER,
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
            if let Some(images) = host {
                let target = images.color;
                if let Some((image, value)) = images.depth_clear {
                    let range = vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::DEPTH)
                        .level_count(1)
                        .layer_count(1);
                    let barrier = vk::MemoryBarrier::default();
                    let access = vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE;
                    let transfer = vk::AccessFlags::TRANSFER_WRITE;
                    let all = vk::PipelineStageFlags::ALL_COMMANDS;
                    let clear = vk::PipelineStageFlags::TRANSFER;
                    gpu.device.cmd_pipeline_barrier(
                        cmd,
                        all,
                        clear,
                        vk::DependencyFlags::empty(),
                        &[barrier.src_access_mask(access).dst_access_mask(transfer)],
                        &[],
                        &[],
                    );
                    gpu.device.cmd_clear_depth_stencil_image(
                        cmd,
                        image,
                        vk::ImageLayout::GENERAL,
                        &vk::ClearDepthStencilValue {
                            depth: value,
                            stencil: 0,
                        },
                        &[range],
                    );
                    gpu.device.cmd_pipeline_barrier(
                        cmd,
                        clear,
                        all,
                        vk::DependencyFlags::empty(),
                        &[barrier.src_access_mask(transfer).dst_access_mask(access)],
                        &[],
                        &[],
                    );
                }
                let display = self.film.display.as_ref().unwrap();
                self.record_display(cmd, display);
                let general = vk::ImageLayout::GENERAL;
                let prior = (
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                );
                let read = (
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_READ,
                );
                let write = (
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_WRITE,
                );
                image_barrier(
                    gpu,
                    cmd,
                    display.raw,
                    general,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    prior,
                    read,
                );
                image_barrier(
                    gpu,
                    cmd,
                    target,
                    general,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    prior,
                    write,
                );
                let layer = vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1);
                let extent = self.film.extent;
                gpu.device.cmd_copy_image(
                    cmd,
                    display.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    target,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[vk::ImageCopy::default()
                        .src_subresource(layer)
                        .dst_subresource(layer)
                        .extent(vk::Extent3D {
                            width: extent.width,
                            height: extent.height,
                            depth: 1,
                        })],
                );
                image_barrier(
                    gpu,
                    cmd,
                    target,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    general,
                    write,
                    prior,
                );
                image_barrier(
                    gpu,
                    cmd,
                    display.raw,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    general,
                    read,
                    prior,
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
                return Ok(FrameStatus::TargetsRecreated);
            }
        }
        Ok(FrameStatus::Submitted)
    }

    unsafe fn record_display(&self, cmd: vk::CommandBuffer, display: &Image) {
        let gpu = &self.gpu;
        let compute = vk::PipelineStageFlags::COMPUTE_SHADER;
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
            (compute, vk::AccessFlags::SHADER_READ),
        );
        image_barrier(
            gpu,
            cmd,
            display.raw,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
            (
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
            ),
            (compute, vk::AccessFlags::SHADER_WRITE),
        );
        gpu.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline.display);
        gpu.device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            self.pipeline.layout,
            0,
            &[self.pipeline.set],
            &[],
        );
        let [x, y] = self
            .display_group
            .expect("display pipeline has a workgroup size");
        gpu.device.cmd_dispatch(
            cmd,
            self.film.extent.width.div_ceil(x.get()),
            self.film.extent.height.div_ceil(y.get()),
            1,
        );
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
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR
                        | vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                ),
            );
        })?;
        readback.read()
    }

    /// 返回当前累积图像的像素宽高。
    pub fn extent(&self) -> (usize, usize) {
        (
            self.film.extent.width as usize,
            self.film.extent.height as usize,
        )
    }

    /// 按 RGBA32F 格式读回线性 HDR 图像。
    pub fn read_hdr(&self) -> Result<Vec<u8>> {
        self.read_image(&self.film.hdr, 16)
    }

    /// 按 RGBA8 格式读回显示转换后的图像。
    pub fn read_display(&self) -> Result<Vec<u8>> {
        let image = self
            .film
            .display
            .as_ref()
            .ok_or(Error::InvalidInput("display output was not requested"))?;
        if self.swapchain.is_none() {
            self.gpu
                .immediate(|cmd| unsafe { self.record_display(cmd, image) })?;
        }
        self.read_image(image, 4)
    }
}

impl Drop for RayDispatch {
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
