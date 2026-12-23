//! 同一时间最多保留一次在途帧提交。
#![allow(unsafe_op_in_unsafe_fn)]

use crate::error::Error;
use crate::{
    RayProgramVariants, Result, TriangleScene,
    gpu::{Buffer, Gpu, Image, image_barrier},
    raytracing::{RtPipeline, RtScene},
};
use ash::{vk, vk::Handle};

use winit::{dpi::PhysicalSize, window::Window};

#[derive(Clone, Copy)]
struct HostImages {
    color: vk::Image,
    atlases: [vk::ImageView; 3],
    depth_clear: Option<(vk::Image, f32)>,
}

// 非活动的管线保留 SBT 和 RR 资源，场景、测光和当前尺寸的 film 只有一份。
#[cfg(all(windows, feature = "streamline"))]
struct Alternate {
    native: bool,
    realtime_format: vk::Format,
    pipeline: RtPipeline,
    reconstruction: Option<crate::reconstruction::Reconstruction>,
}

// 查询期间只保留原管线独占的资源。场景、film、测光与图集归会话所有。
struct SuspendedTrace {
    pipeline: RtPipeline,
    params: Buffer,
    history: Option<Buffer>,
    single_pass: bool,
    pre_trace_enabled: bool,
}

/// 当前设备的单缓冲、光追派发和加速结构容量。显存预算是快照，不保证后续分配成功。
pub struct QueryLimits<'a> {
    gpu: &'a Gpu,
    pub storage_bytes: u64,
    pub primitives: u64,
    pub invocations: u32,
    max_allocation: u64,
    available: u64,
}

impl<'a> QueryLimits<'a> {
    fn new(gpu: &'a Gpu) -> Result<Self> {
        if !gpu.ray_query {
            return Err(Error::InvalidInput("ray query unavailable"));
        }
        let mut accel = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
        let mut memory = vk::PhysicalDeviceMaintenance3Properties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default()
            .push_next(&mut accel)
            .push_next(&mut memory);
        unsafe {
            gpu.instance
                .get_physical_device_properties2(gpu.physical, &mut properties);
        }
        let limits = properties.properties.limits;
        let budget_supported = unsafe {
            gpu.instance
                .enumerate_device_extension_properties(gpu.physical)?
        }
        .iter()
        .any(|ext| ext.extension_name_as_c_str().ok() == Some(ash::ext::memory_budget::NAME));
        let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        if budget_supported {
            unsafe {
                gpu.instance.get_physical_device_memory_properties2(
                    gpu.physical,
                    &mut vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget),
                );
            }
        }
        let available = gpu
            .memory
            .memory_heaps_as_slice()
            .iter()
            .enumerate()
            .filter(|(_, h)| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
            .map(|(i, h)| {
                if budget_supported {
                    budget.heap_budget[i].saturating_sub(budget.heap_usage[i])
                } else {
                    h.size
                }
            })
            .max()
            .unwrap_or(0);
        Ok(Self {
            gpu,
            storage_bytes: u64::from(limits.max_storage_buffer_range)
                .min(memory.max_memory_allocation_size),
            max_allocation: memory.max_memory_allocation_size,
            primitives: accel.max_primitive_count,
            invocations: gpu.rt_properties.max_ray_dispatch_invocation_count,
            available,
        })
    }

    /// 仅询问驱动构建尺寸，计入 BLAS、TLAS、共享 scratch 和实例记录，不创建资源。
    pub fn fits(&self, count: u32, workspace_bytes: u64) -> bool {
        if count == 0 || u64::from(count) > self.primitives || workspace_bytes > self.storage_bytes
        {
            return false;
        }
        let sizes = crate::raytracing::AabbQuery::sizes(self.gpu, count);
        sizes.iter().all(|&n| n <= self.max_allocation)
            && sizes
                .into_iter()
                .fold(workspace_bytes + 64, u64::saturating_add)
                <= self.available
    }
}

struct Film {
    color: Image,
    format: vk::Format,
    display: Option<Image>,
    composite: Option<Image>,
    extent: vk::Extent2D,
}

// 与 color.slang 的 LinearBt2020::to_linear_bt709 一致。仅截图或离屏读回时转换。
fn rr_to_bt709([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    let color::SceneLinearBt709([r, g, b]) = color::SceneLinearBt2020([r, g, b]).into();
    [r, g, b, a]
}

fn metered_display(transform: drt::DisplayTransform, rr: bool) -> crate::DisplayProgram<'static> {
    crate::DisplayProgram {
        spirv: if cfg!(feature = "overlay") {
            transform.linear_metered_spirv(rr)
        } else if rr {
            transform.reconstruction_spirv()
        } else {
            transform.metered_spirv()
        },
        entry: c"display_main",
        workgroup: [std::num::NonZeroU32::new(8).unwrap(); 2],
        debug_info: drt::DISPLAY_DEBUG_INFO,
    }
}

impl Film {
    fn new(
        gpu: &mut Gpu,
        extent: vk::Extent2D,
        format: vk::Format,
        use_display: bool,
        linear_ui: bool,
    ) -> Result<Self> {
        let sampled =
            if format == vk::Format::R16G16B16A16_SFLOAT || cfg!(feature = "circular-bloom") {
                vk::ImageUsageFlags::SAMPLED
            } else {
                vk::ImageUsageFlags::empty()
            };
        let color = Image::new(
            gpu,
            extent,
            format,
            sampled
                | vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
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
        let composite = linear_ui
            .then(|| {
                Image::new(
                    gpu,
                    extent,
                    vk::Format::R16G16B16A16_SFLOAT,
                    vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::COLOR_ATTACHMENT,
                )
            })
            .transpose()?;
        gpu.record(|gpu, cmd| unsafe {
            for image in std::iter::once(color.raw)
                .chain(display.as_ref().map(|d| d.raw))
                .chain(composite.as_ref().map(|d| d.raw))
            {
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
            color,
            format,
            display,
            composite,
            extent,
        })
    }
}

struct Swapchain {
    device: ash::Device,
    swapchain_api: ash::khr::swapchain::Device,
    raw: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    // 每个 swapchain image 一个呈现信号量；重新 acquire 该 image 后才复用。
    finished: Vec<vk::Semaphore>,
    extent: vk::Extent2D,
}

impl Swapchain {
    fn new(gpu: &Gpu, size: PhysicalSize<u32>) -> Result<Self> {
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
                device: gpu.device.clone(),
                swapchain_api: gpu.swapchain_api.clone(),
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
                self.device.destroy_semaphore(semaphore, None);
            }
            self.swapchain_api.destroy_swapchain(self.raw, None);
        }
    }
}

fn create_render_targets(
    gpu: &mut Gpu,
    size: PhysicalSize<u32>,
    windowed: bool,
    format: vk::Format,
    use_display: bool,
    linear_ui: bool,
) -> Result<(Film, Option<Swapchain>)> {
    if windowed {
        let swapchain = Swapchain::new(gpu, size)?;
        let film = Film::new(gpu, swapchain.extent, format, use_display, linear_ui)?;
        return Ok((film, Some(swapchain)));
    }
    let extent = vk::Extent2D {
        width: size.width,
        height: size.height,
    };
    Ok((
        Film::new(gpu, extent, format, use_display, linear_ui)?,
        None,
    ))
}

/// 提交结果，用于通知调用方图像内容是否有效。
pub enum FrameStatus {
    Submitted,
    Skipped,
    TargetsRecreated,
}

/// 当前会话内单调分配的几何编号。关闭会话时调用方须丢弃全部编号，重开后从头分配。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RayGeometry(u64);

impl RayGeometry {
    fn issue(&mut self) -> Result<Self> {
        self.0 = self
            .0
            .checked_add(1)
            .ok_or(Error::InvalidInput("geometry identifiers exhausted"))?;
        Ok(*self)
    }
}
/// 独占候选模板和皮肤，成功安装前旧目录仍然有效。
pub struct TemplateBuilder<'a> {
    dispatch: &'a mut RayDispatch,
    geometry: Vec<crate::raytracing::QuadTemplate>,
    skins: Vec<Buffer>,
}
trait Prepare: Sized {
    fn dispatch(&mut self) -> &mut RayDispatch;

    fn prepare<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.prepare_with(false, work)
    }

    /// 只有最后一步录制一次 GPU 工作的操作可以直接追加到同一命令缓冲。
    fn prepare_with<T>(
        &mut self,
        append: bool,
        work: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let Some(checkpoint) = self.dispatch().gpu.checkpoint(append)? else {
            return work(self);
        };
        let mut guard = scopeguard::guard((self, checkpoint), |(owner, checkpoint)| {
            let dispatch = owner.dispatch();
            dispatch.gpu.end_preparation(checkpoint, false);
            // 索引前缀可能刚扩容，其初始化上传也已撤回。旧命令引用的缓冲仍由本帧持有。
            if let Some(indices) = dispatch.quad_indices.take() {
                dispatch.gpu.retire(indices);
            }
        });
        let result = work(guard.0);
        if result.is_ok() {
            let (owner, checkpoint) = scopeguard::ScopeGuard::into_inner(guard);
            owner.dispatch().gpu.end_preparation(checkpoint, true);
        }
        result
    }
}
impl Prepare for TemplateBuilder<'_> {
    fn dispatch(&mut self) -> &mut RayDispatch {
        self.dispatch
    }
}
impl Prepare for RayDispatch {
    fn dispatch(&mut self) -> &mut RayDispatch {
        self
    }
}
impl TemplateBuilder<'_> {
    /// 指定模板实例的 SBT 命中记录，须在 install 之前完成。新模板默认使用记录 0。
    pub fn set_hit_record(&mut self, slot: u32, record: u32) -> Result<()> {
        self.dispatch.pipeline.check_hit_record(record)?;
        self.geometry
            .get_mut(slot as usize)
            .ok_or(Error::InvalidInput("unknown template"))?
            .hit_record = record;
        Ok(())
    }

    /// 构建模板的局部面光源树，安装时发布。重复调用替换该槽尚未发布的灯。
    pub fn set_lights(&mut self, slot: u32, quads: &[crate::LightQuad]) -> Result<()> {
        self.prepare_with(true, |this| {
            let g = this
                .geometry
                .get_mut(slot as usize)
                .ok_or(Error::InvalidInput("unknown light template"))?;
            let tree = this.dispatch.build_local_lights(quads, g.quad_count)?;
            if let Some(old) = std::mem::replace(&mut g.lights, tree) {
                this.dispatch.gpu.retire(old);
            }
            Ok(())
        })
    }
    /// 下一个模板的槽号，与安装后的地址表顺序一致。
    pub fn next_slot(&self) -> Result<u32> {
        self.geometry
            .len()
            .try_into()
            .map_err(|_| Error::InvalidInput("too many templates"))
    }
    /// 录制部件 BLAS 构建，返回本代固定槽号。
    pub fn build_template(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
    ) -> Result<u32> {
        self.build(positions, attributes, None, false)
    }

    /// 使用已安装目录按 012、023 顺序构建带 OMM 的模板。
    pub fn build_template_with_micromap(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        indices: &[u32],
    ) -> Result<u32> {
        self.build_template_with_micromap_sided(positions, attributes, indices, false)
    }
    /// 为同一绕序策略的一组模板面选择硬件裁背，管线须同时指定射线裁背标志。
    pub fn build_template_with_micromap_sided(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        indices: &[u32],
        cull_back_faces: bool,
    ) -> Result<u32> {
        let binding = crate::micromap::Binding::new(
            &mut self.dispatch.gpu,
            self.dispatch.opacity_maps.as_ref(),
            indices,
            positions.len(),
        )?;
        self.build(positions, attributes, Some(&binding), cull_back_faces)
    }
    fn build(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        binding: Option<&crate::micromap::Binding>,
        cull_back_faces: bool,
    ) -> Result<u32> {
        self.prepare_with(true, |this| {
            let slot = this.next_slot()?;
            this.geometry.push(RtScene::indexed_quads(
                &mut this.dispatch.gpu,
                positions,
                &mut this.dispatch.quad_indices,
                this.dispatch.opaque && binding.is_none(),
                attributes,
                binding,
                cull_back_faces,
            )?);
            Ok(slot)
        })
    }
    /// 上传代内只读数据；返回的设备地址有效至模板换代或会话关闭。
    pub fn upload_shader_data(&mut self, bytes: &[u8]) -> Result<u64> {
        self.prepare_with(true, |this| {
            if bytes.is_empty() {
                return Err(Error::InvalidInput("empty shader data"));
            }
            let data = Buffer::upload(
                &mut this.dispatch.gpu,
                bytes,
                vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | vk::BufferUsageFlags::STORAGE_BUFFER,
            )?;
            let address = data.address();
            this.skins.push(data);
            Ok(address)
        })
    }
    /// 在途工作结束且旧 TLAS 已撤下后替换目录。失败时保留旧代。
    pub fn install(self) -> Result<()> {
        self.install_catalog(true)
    }

    /// 安装目录时保留当前静态场景。仅当场景仍引用旧模板时撤回动态实例。
    pub fn install_preserving_static(self) -> Result<()> {
        let withdraw = self.dispatch.scene_uses_templates;
        self.install_catalog(withdraw)
    }

    fn install_catalog(mut self, withdraw: bool) -> Result<()> {
        self.prepare(|this| {
            let table = crate::raytracing::TemplateCatalog::prepare_table(
                &mut this.dispatch.gpu,
                &this.geometry,
            )?;
            if withdraw {
                this.dispatch.replace_dynamic(Default::default(), &[])?;
            }
            if let Some(extra) = this.dispatch.dynamic_geometry.take() {
                this.dispatch.release_geometry(extra)?;
            }
            let next = crate::raytracing::TemplateCatalog::new(
                table,
                std::mem::take(&mut this.geometry),
                std::mem::take(&mut this.skins),
            );
            if let Some(old) = this.dispatch.templates.replace(next) {
                this.dispatch.gpu.retire(old);
            }
            this.dispatch.prune_retired_maps();
            Ok(())
        })
    }
}
impl Drop for TemplateBuilder<'_> {
    fn drop(&mut self) {
        if !self.geometry.is_empty() || !self.skins.is_empty() {
            self.dispatch.gpu.retire((
                std::mem::take(&mut self.geometry),
                std::mem::take(&mut self.skins),
            ));
        }
    }
}
/// 管理光追与可选的图像转换、呈现和回读所需的 Vulkan 资源。
/// 上传和构建先录入本帧，返回的几何编号可立即用于后续准备工作。
/// 绘制时一次提交上传、构建及光追；显式跳帧或回读也会提交已准备的工作。
/// 应用一次只持有一个活动会话，须先释放旧会话及其几何编号再创建新会话。
pub struct RayDispatch {
    #[cfg(feature = "atmosphere")]
    sky: Option<crate::sky::Sky>,
    #[cfg(feature = "atmosphere")]
    spectral_sky: Option<[crate::sky::Sky; 1]>,
    #[cfg(all(windows, feature = "streamline"))]
    reconstruction: Option<crate::reconstruction::Reconstruction>,
    #[cfg(all(windows, feature = "streamline"))]
    alternate: Option<Box<Alternate>>,
    meter: Option<crate::metering::Meter>,
    stage_timer: Option<crate::timing::Timer>,
    #[cfg(feature = "circular-bloom")]
    bloom: Option<crate::bloom::Bloom>,
    #[cfg(feature = "circular-bloom")]
    bloom_enabled: bool,
    light_builder: Option<crate::lights::Builder>,
    static_lights: Option<crate::lights::World>,
    dynamic_lights: Option<crate::lights::World>,
    empty_lights: Buffer,
    quad_indices: Option<Buffer>,
    expansion: Option<crate::instances::Expansion>,

    scene: RtScene,
    scene_uses_templates: bool,
    // 场景先析构，随后才释放被 TLAS 引用的模板。
    templates: Option<crate::raytracing::TemplateCatalog>,
    pipeline: RtPipeline,
    params: Buffer,
    pre_trace_storage: Option<Buffer>,
    pre_trace_enabled: bool,
    single_pass: bool,
    #[cfg(feature = "overlay")]
    overlay: Option<crate::overlay::Overlay>,
    film: Film,
    atlas: Option<Image>,
    dynamic_geometry: Option<RayGeometry>,
    shader_resources: Option<Buffer>,
    shader_tables: Option<crate::shader_tables::ShaderTables>,
    spectrum_tables: Option<crate::spectrum_tables::SpectrumTables>,
    shader_history: Option<Buffer>,
    aabb_query: Option<crate::raytracing::AabbQuery>,
    suspended: Option<Box<SuspendedTrace>>,
    swapchain: Option<Swapchain>,
    bindings_dirty: bool,
    #[cfg(feature = "frame-timing")]
    fence_wait: std::time::Duration,
    in_flight: bool,
    previous: crate::submission::Submission,
    command: vk::CommandBuffer,
    fence: vk::Fence,
    acquired: vk::Semaphore,
    display_group: Option<[std::num::NonZeroU32; 2]>,
    opaque: bool,
    minimized: bool,
    prefix: Option<crate::instances::Prefix>,
    prefix_ids: Vec<RayGeometry>,
    last_geometry: RayGeometry,
    geometries: std::collections::HashMap<RayGeometry, crate::raytracing::QuadTemplate>,
    opacity_maps: Option<crate::micromap::Maps>,
    retired_maps: Vec<crate::micromap::Maps>,
    // 所有 Vulkan 子对象均先于唯一设备所有者析构。
    gpu: Gpu,
}

impl RayDispatch {
    /// 释放全部会话资源，再汇总验证回调收到的错误，包含设备销毁阶段。
    pub fn close(mut self) -> Result<()> {
        let errors = self.gpu.validation_events.take();
        drop(self);
        let count = errors.map_or(0, |events| events.into_iter().count());
        if count != 0 {
            return Err(Error::Validation(count));
        }
        Ok(())
    }

    /// 借用该呈现会话独占的窗口。
    pub fn window(&self) -> Option<&Window> {
        self.gpu.window.as_ref()
    }
    /// 初始化渐进式光线追踪，传入窗口时启用交换链呈现。
    #[cfg(feature = "standalone")]
    pub fn new<'a, 'shader>(
        window: Option<Window>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        program: impl Into<RayProgramVariants<'shader>>,
        uniform_bytes: usize,
        display_program: impl Into<crate::RayOutput<'a>>,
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
    #[cfg(feature = "standalone")]
    pub fn new_instanced<'a, 'shader>(
        window: Option<Window>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: impl Into<RayProgramVariants<'shader>>,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        output: impl Into<crate::RayOutput<'a>>,
    ) -> Result<Self> {
        Self::new_instanced_with_micromap(
            window,
            size,
            validate,
            scene_data,
            instances,
            program,
            any_hit,
            uniform_bytes,
            output,
            None,
        )
    }

    /// 选择设备后，若设备可用则仅创建 OMM 变体；否则使用普通程序。
    #[cfg(feature = "standalone")]
    pub fn new_instanced_with_micromap<'a, 'shader, P: Into<RayProgramVariants<'shader>>>(
        window: Option<Window>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: P,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        output: impl Into<crate::RayOutput<'a>>,
        omm: Option<(P, &[u8])>,
    ) -> Result<Self> {
        let output = output.into();
        let program = program.into();
        let omm = omm.map(|(program, hit)| (program.into(), hit));
        let debug =
            program.program.debug_info || omm.as_ref().is_some_and(|(p, _)| p.program.debug_info);
        let requested = crate::RayFeatures {
            opacity_micromap: omm.is_some(),
            shader_reorder: false,
        };
        let query = program.aabb_query.is_some()
            || omm
                .as_ref()
                .is_some_and(|(program, _)| program.aabb_query.is_some());
        Self::new_instanced_configured(
            window,
            size,
            validate,
            scene_data,
            instances,
            uniform_bytes,
            output,
            requested,
            debug,
            query,
            |enabled, _| {
                Ok(match omm {
                    Some((program, hit)) if enabled.opacity_micromap => (program, Some(hit)),
                    _ => (program, any_hit),
                })
            },
        )
    }

    /// 创建设备后以实际启用的特性选择一次 SPIR-V 和命中变体。shader_debug_info
    /// 须涵盖候选 shader 的调试信息，供 Vulkan 1.2 提前启用非语义指令扩展。
    #[cfg(feature = "standalone")]
    pub fn new_instanced_with_features<'a, 'shader, 'hit, P: Into<RayProgramVariants<'shader>>>(
        window: Option<Window>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        uniform_bytes: usize,
        output: impl Into<crate::RayOutput<'a>>,
        requested: crate::RayFeatures,
        shader_debug_info: bool,
        select: impl FnOnce(crate::RayFeatures) -> (P, Option<&'hit [u8]>),
    ) -> Result<Self> {
        Self::new_instanced_configured(
            window,
            size,
            validate,
            scene_data,
            instances,
            uniform_bytes,
            output,
            requested,
            shader_debug_info,
            false,
            |features, _| Ok(select(features)),
        )
    }

    /// 在离屏设备选定之后、分配工作区之前，用同一设备的限制决定查询程序和派发规模。
    #[cfg(feature = "standalone")]
    pub fn new_instanced_query<'a, 'shader>(
        size: PhysicalSize<u32>,
        validate: bool,
        scene: TriangleScene<'_>,
        uniform_bytes: usize,
        output: crate::RayOutput<'a>,
        shader_debug_info: bool,
        requested: crate::RayFeatures,
        select: impl FnOnce(
            crate::RayFeatures,
            QueryLimits<'_>,
        ) -> Result<(RayProgramVariants<'shader>, Option<&'shader [u8]>)>,
    ) -> Result<Self> {
        Self::new_instanced_configured(
            None,
            size,
            validate,
            scene,
            &[],
            uniform_bytes,
            output,
            requested,
            shader_debug_info,
            true,
            |features, gpu| select(features, QueryLimits::new(gpu)?),
        )
    }

    /// 从分带光追切换到查询前，等待在途帧并释放本轮临时区，再获取设备预算。
    /// 即使没有安装查询程序，下一轮光追也能按当前尺寸重新分配。
    pub fn prepare_query_limits(&mut self) -> Result<QueryLimits<'_>> {
        if self.pipeline.bands.is_some() {
            self.complete_frame()?;
            self.shader_history = None;
        }
        self.query_limits()
    }

    /// 获取当前设备的查询预算。只在新建查询管线时采集，不能跨帧假设剩余显存不变。
    pub fn query_limits(&self) -> Result<QueryLimits<'_>> {
        QueryLimits::new(&self.gpu)
    }

    #[cfg(feature = "standalone")]
    fn new_instanced_configured<'a, 'shader, 'hit, P: Into<RayProgramVariants<'shader>>>(
        window: Option<Window>,
        size: PhysicalSize<u32>,
        validate: bool,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        uniform_bytes: usize,
        output: impl Into<crate::RayOutput<'a>>,
        requested: crate::RayFeatures,
        shader_debug_info: bool,
        ray_query: bool,
        select: impl FnOnce(crate::RayFeatures, &Gpu) -> Result<(P, Option<&'hit [u8]>)>,
    ) -> Result<Self> {
        let output = output.into();
        let debug = shader_debug_info
            || matches!(output,crate::RayOutput::Hdr(Some(shader)) if shader.debug_info)
            || matches!(
                output,
                crate::RayOutput::AutoExposure(_) | crate::RayOutput::Reconstruction(_)
            ) && drt::DISPLAY_DEBUG_INFO;
        let gpu = if ray_query {
            Gpu::new_with_ray_query(window, validate, debug, requested, true)?
        } else {
            Gpu::new(window, validate, debug, requested)?
        };
        let (program, any_hit) = select(
            crate::RayFeatures {
                opacity_micromap: gpu.micromap_limits.is_some(),
                shader_reorder: gpu.shader_reorder,
            },
            &gpu,
        )?;
        let program = program.into();
        if program.aabb_query.is_some() && !ray_query {
            return Err(Error::InvalidInput(
                "AABB queries require an owned ray query device",
            ));
        }
        Self::with_gpu(
            gpu,
            size,
            scene_data,
            instances,
            program,
            any_hit,
            uniform_bytes,
            output,
        )
    }

    /// 在宿主设备上创建离屏光追管线与私有命令池。
    /// # Safety
    /// ray_query 为真时，设备须已启用 VK_KHR_ray_query 和 rayQuery。
    /// 句柄必须来自启用 BDA、AS 和 RT pipeline 的同一设备，宿主须保持其存活并串行提交同一队列。
    pub unsafe fn new_borrowed<'a, 'shader>(
        host: crate::BorrowedDevice,
        size: PhysicalSize<u32>,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: impl Into<RayProgramVariants<'shader>>,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        output: impl Into<crate::RayOutput<'a>>,
    ) -> Result<Self> {
        let program = program.into();
        if program.aabb_query.is_some() && !host.ray_query {
            return Err(Error::InvalidInput(
                "AABB queries require rayQuery on the host device",
            ));
        }
        let gpu = unsafe { Gpu::borrow(host) }?;
        Self::with_gpu(
            gpu,
            size,
            scene_data,
            instances,
            program,
            any_hit,
            uniform_bytes,
            output.into(),
        )
    }

    fn with_gpu(
        mut gpu: Gpu,
        size: PhysicalSize<u32>,
        scene_data: TriangleScene<'_>,
        instances: &[crate::TriangleInstance],
        program: RayProgramVariants<'_>,
        any_hit: Option<&[u8]>,
        uniform_bytes: usize,
        output: crate::RayOutput<'_>,
    ) -> Result<Self> {
        if size.width == 0 || size.height == 0 {
            return Err(Error::InvalidInput("empty initial render extent"));
        }
        if uniform_bytes == 0 {
            return Err(Error::InvalidInput("empty uniform block"));
        }
        let rr = matches!(output, crate::RayOutput::Reconstruction(_));
        if rr && (program.guides.is_none() || !cfg!(all(windows, feature = "streamline"))) {
            return Err(Error::InvalidInput(
                "RR requires guide stages and Streamline",
            ));
        }
        let (format, display_program) = match output {
            crate::RayOutput::Rgba8 => (vk::Format::R8G8B8A8_UNORM, None),
            crate::RayOutput::AutoExposure(transform)
            | crate::RayOutput::Reconstruction(transform) => (
                if rr {
                    vk::Format::R16G16B16A16_SFLOAT
                } else {
                    vk::Format::R32G32B32A32_SFLOAT
                },
                Some(metered_display(transform, rr)),
            ),
            crate::RayOutput::Hdr(display) => (vk::Format::R32G32B32A32_SFLOAT, display),
        };
        let metered = matches!(
            output,
            crate::RayOutput::AutoExposure(_) | crate::RayOutput::Reconstruction(_)
        );
        let linear_ui = metered && cfg!(feature = "overlay");
        let use_display = display_program.is_some();
        if gpu.window.is_some() && matches!(output, crate::RayOutput::Hdr(None)) {
            return Err(Error::InvalidInput(
                "window presentation requires RGBA8 output",
            ));
        }
        for format in std::iter::once(format)
            .chain(use_display.then_some(vk::Format::R8G8B8A8_UNORM))
            .chain(linear_ui.then_some(vk::Format::R16G16B16A16_SFLOAT))
        {
            let mut required =
                vk::FormatFeatureFlags::STORAGE_IMAGE | vk::FormatFeatureFlags::TRANSFER_SRC;
            if linear_ui && format == vk::Format::R16G16B16A16_SFLOAT {
                required |= vk::FormatFeatureFlags::COLOR_ATTACHMENT
                    | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND;
            }
            if gpu.window.is_some() && format == vk::Format::R8G8B8A8_UNORM {
                required |= vk::FormatFeatureFlags::BLIT_SRC;
            }
            let props = unsafe {
                gpu.instance
                    .get_physical_device_format_properties(gpu.physical, format)
            };
            if !props.optimal_tiling_features.contains(required) {
                return Err(Error::ImageFormat(format));
            }
        }
        let scene = RtScene::new(&mut gpu, scene_data, instances, any_hit.is_none())?;

        let params = Buffer::resident(
            &gpu,
            uniform_bytes as u64,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
        )?;
        let windowed = gpu.window.is_some();
        let (film, swapchain) =
            create_render_targets(&mut gpu, size, windowed, format, use_display, linear_ui)?;
        let pipeline = RtPipeline::new(&mut gpu, &program, any_hit, display_program, metered, rr)?;
        let aabb_query = program
            .aabb_query
            .map(|(offset, capacity)| {
                let query = crate::raytracing::AabbQuery::new(&mut gpu, offset, capacity)?;
                query.bind(&gpu, pipeline.set);
                Ok::<_, Error>(query)
            })
            .transpose()?;
        let meter = metered
            .then(|| crate::metering::Meter::new(&gpu))
            .transpose()?;
        let empty_lights = Buffer::upload(
            &mut gpu,
            bytemuck::cast_slice(&[crate::lights::Header::default(); 2]),
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let mut renderer = Self {
            #[cfg(feature = "atmosphere")]
            sky: None,
            #[cfg(feature = "atmosphere")]
            spectral_sky: None,
            #[cfg(all(windows, feature = "streamline"))]
            reconstruction: None,
            #[cfg(all(windows, feature = "streamline"))]
            alternate: None,
            meter,
            stage_timer: None,
            #[cfg(feature = "circular-bloom")]
            bloom: None,
            #[cfg(feature = "circular-bloom")]
            bloom_enabled: false,
            light_builder: None,
            static_lights: None,
            dynamic_lights: None,
            empty_lights,
            opacity_maps: None,
            retired_maps: Vec::new(),
            quad_indices: None,
            expansion: None,
            templates: None,
            prefix: None,
            prefix_ids: Vec::new(),
            last_geometry: RayGeometry(0),
            geometries: Default::default(),
            gpu,
            scene,
            scene_uses_templates: false,
            pipeline,
            params,
            pre_trace_storage: None,
            pre_trace_enabled: true,
            single_pass: false,
            #[cfg(feature = "overlay")]
            overlay: None,
            film,
            atlas: None,
            dynamic_geometry: None,
            shader_resources: None,
            shader_tables: None,
            spectrum_tables: None,
            shader_history: None,
            aabb_query,
            suspended: None,
            swapchain,
            previous: Default::default(),
            bindings_dirty: true,
            #[cfg(feature = "frame-timing")]
            fence_wait: Default::default(),
            in_flight: false,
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
        self.prepare(|this| {
            let scene = RtScene::new(&mut this.gpu, data, instances, this.opaque)?;
            this.install_static_lights(None);
            this.bind_scene(scene, false);
            if let Some(old) = this.prefix.take() {
                this.gpu.retire(old);
            }
            this.prefix_ids.clear();
            Ok(())
        })
    }

    fn build_local_lights(
        &mut self,
        quads: &[crate::LightQuad],
        quad_count: u32,
    ) -> Result<Option<crate::lights::Tree>> {
        if quads.last().is_some_and(|q| q.quad >= quad_count) {
            return Err(Error::InvalidInput("light quad outside geometry"));
        }
        if quads.is_empty() {
            return Ok(None);
        }
        if self.light_builder.is_none() {
            self.light_builder = Some(crate::lights::Builder::new(&self.gpu)?);
        }
        self.light_builder
            .as_ref()
            .unwrap()
            .local(&mut self.gpu, quads)
    }

    /// 录制几何的局部灯树构建。允许反复更新未发布的几何；失败时旧树仍有效。
    pub fn set_geometry_lights(
        &mut self,
        id: RayGeometry,
        quads: &[crate::LightQuad],
    ) -> Result<()> {
        self.prepare(|this| {
            if this.prefix_ids.contains(&id) || this.scene.geometry_ids.contains(&id) {
                return Err(Error::InvalidInput("light geometry is still published"));
            }
            let count = this
                .geometries
                .get(&id)
                .ok_or(Error::InvalidInput("unknown light geometry"))?
                .quad_count;
            let tree = this.build_local_lights(quads, count)?;
            if let Some(old) =
                std::mem::replace(&mut this.geometries.get_mut(&id).unwrap().lights, tree)
            {
                this.gpu.retire(old);
            }
            Ok(())
        })
    }

    fn install_static_lights(&mut self, world: Option<crate::lights::World>) {
        if let Some(old) = self.dynamic_lights.take() {
            self.gpu.retire(old);
        }
        if let Some(old) = std::mem::replace(&mut self.static_lights, world) {
            self.gpu.after_frame(move |s| old.recycle(s));
        }
        self.bindings_dirty = true;
    }
    // 上一帧的描述符要保活到 fence。准备阶段只替换所有者，最终提交前才更新绑定。
    fn update_bindings(&mut self, host: Option<HostImages>) {
        if self.bindings_dirty {
            let mapped = self.film.composite.as_ref().or(self.film.display.as_ref());
            self.pipeline.bind_resources(
                &self.scene,
                &self.params,
                self.film.color.view,
                mapped.map(|d| d.view),
            );
            let bind_pair = |set, input, output| {
                let infos = [input, output].map(|view| {
                    vk::DescriptorImageInfo::default()
                        .image_view(view)
                        .image_layout(vk::ImageLayout::GENERAL)
                });
                let writes = [0usize, 1].map(|i| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(1 + i as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                        .image_info(std::slice::from_ref(&infos[i]))
                });
                unsafe {
                    self.gpu.device.update_descriptor_sets(&writes, &[]);
                }
            };
            if let Some(linear) = &self.film.composite {
                bind_pair(
                    self.pipeline.encode_set,
                    linear.view,
                    self.film.display.as_ref().unwrap().view,
                );
            }
            #[cfg(feature = "circular-bloom")]
            if let Some(display) = mapped {
                let input = if self.bloom_enabled {
                    self.bloom.as_ref().expect("enabled bloom").output()
                } else {
                    self.film.color.view
                };
                bind_pair(self.pipeline.display_set, input, display.view);
            }
            let binding = self
                .dynamic_lights
                .as_ref()
                .or(self.static_lights.as_ref())
                .map_or(self.empty_lights.raw, |w| w.binding.raw);
            self.pipeline.bind_lights(binding);
            if let Some(tables) = &self.shader_tables {
                tables.bind(self.pipeline.set);
            }
            if let Some(tables) = &self.spectrum_tables {
                tables.bind(self.pipeline.set);
            }
            #[cfg(feature = "atmosphere")]
            if let Some(groups) = &self.spectral_sky {
                for (i, group) in groups.iter().enumerate() {
                    group.bind_volume(self.pipeline.set, i as u32);
                }
            }
            self.bindings_dirty = false;
        }
        if let Some(images) = host {
            self.bind_atlases(images.atlases);
        } else if let Some(atlas) = &self.atlas {
            self.bind_atlases([atlas.view; 3]);
        }
    }

    /// 四个局部 xyz 顶点定义一个 quad，设备共用 012、023 索引前缀。
    /// 图元号右移一位得到本批 quad 槽；输入顶点在调用返回后即可回收。
    pub fn build_quads(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
    ) -> Result<crate::RayGeometry> {
        self.build_quads_with_opacity(positions, attributes, self.opaque)
    }
    /// 所有图元均无需 any-hit 时以 OPAQUE 构建一个 BLAS，让遍历直接接受交点。
    pub fn build_quads_with_opacity(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        opaque: bool,
    ) -> Result<crate::RayGeometry> {
        self.prepare(|this| {
            let geom = RtScene::indexed_quads(
                &mut this.gpu,
                positions,
                &mut this.quad_indices,
                opaque,
                attributes,
                None,
                false,
            )?;
            this.store_geometry(geom)
        })
    }

    /// 返回选中管线支持的二值、四值最大细分级别。
    pub fn micromap_limits(&self) -> Option<[u32; 2]> {
        self.gpu.micromap_limits
    }

    /// 录制整代 OMM 目录的烘焙命令供后续 BLAS 构建复用。空目录仅可引用四个 special index。
    /// 构建失败时旧目录仍有效。
    pub fn set_opacity_maps(&mut self, maps: &[crate::OpacityMap<'_>]) -> Result<()> {
        self.prepare(|this| {
            let next = crate::micromap::Maps::build(&mut this.gpu, maps)?;
            if let Some(old) = std::mem::replace(&mut this.opacity_maps, next) {
                if old.discardable {
                    this.gpu.retire(old);
                } else {
                    this.retired_maps.push(old);
                }
            }
            this.prune_retired_maps();
            Ok(())
        })
    }

    // VK_FALSE 的 discardable 表示遍历仍可访问 micromap。资源代交接时按尚存 BLAS 保活。
    fn prune_retired_maps(&mut self) {
        for map in self.retired_maps.extract_if(.., |map| {
            !(self.geometries.values().any(|g| g.micromap == map.raw)
                || self
                    .templates
                    .as_ref()
                    .is_some_and(|c| c.geometries.iter().any(|g| g.micromap == map.raw)))
        }) {
            self.gpu.retire(map);
        }
    }

    /// 对每个 quad 的 012、023 分别指定一个目录索引或 Vulkan 特殊覆盖值。
    pub fn build_quads_with_micromap(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        indices: &[u32],
    ) -> Result<RayGeometry> {
        self.build_quads_with_micromap_sided(positions, attributes, indices, false)
    }
    /// 为全单面的 BLAS 启用实例绕序裁背，双面 BLAS 继续忽略射线裁背标志。
    pub fn build_quads_with_micromap_sided(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        indices: &[u32],
        cull_back_faces: bool,
    ) -> Result<RayGeometry> {
        self.prepare(|this| {
            // 全部三角形均已知不透明时，直接以不透明几何构建并保留该实例的裁背方式。
            let opaque = this.gpu.micromap_limits.is_some()
                && !indices.is_empty()
                && positions.len().checked_mul(2) == Some(indices.len())
                && indices.iter().all(|&i| {
                    i == vk::OpacityMicromapSpecialIndexEXT::FULLY_OPAQUE.as_raw() as u32
                });
            let binding = if opaque {
                None
            } else {
                Some(crate::micromap::Binding::new(
                    &mut this.gpu,
                    this.opacity_maps.as_ref(),
                    indices,
                    positions.len(),
                )?)
            };
            let geometry = RtScene::indexed_quads(
                &mut this.gpu,
                positions,
                &mut this.quad_indices,
                opaque,
                attributes,
                binding.as_ref(),
                cull_back_faces,
            )?;
            this.store_geometry(geometry)
        })
    }

    /// 把连续材质段建在同一 BLAS。射线须使用 SBT geometry stride 1，调用方的属性布局
    /// 须支持 GeometryIndex。非空微映射索引每个 quad 两个，所有段共用当前资源代。
    pub fn build_quad_groups(
        &mut self,
        positions: &[[[f32; 3]; 4]],
        attributes: &[u8],
        groups: &[crate::QuadGroup<'_>],
        first_record: u32,
        cull_back_faces: bool,
    ) -> Result<RayGeometry> {
        self.prepare_with(true, |this| {
            // 先保留编号，BLAS 录制后仅剩不可失败的登记，可与已就绪区块共用命令缓冲。
            let id = this.last_geometry.issue()?;
            let last = u32::try_from(groups.len())
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| n.checked_add(first_record))
                .ok_or(Error::InvalidInput("invalid SBT span"))?;
            this.pipeline.check_hit_record(last)?;
            let mut bindings = Vec::with_capacity(groups.len());
            for g in groups {
                let mapped = !g.opacity_indices.is_empty();
                if mapped
                    && (this.gpu.micromap_limits.is_none()
                        || g.opacity_indices.len() as u64 != 2 * u64::from(g.count))
                {
                    return Err(Error::InvalidInput("invalid grouped opacity indices"));
                }
                let opaque = if mapped {
                    g.opacity_indices.iter().all(|&n| {
                        n == vk::OpacityMicromapSpecialIndexEXT::FULLY_OPAQUE.as_raw() as u32
                    })
                } else {
                    g.opaque
                };
                let binding = if mapped && !opaque {
                    Some(crate::micromap::Binding::new(
                        &mut this.gpu,
                        this.opacity_maps.as_ref(),
                        g.opacity_indices,
                        g.count as usize,
                    )?)
                } else {
                    None
                };
                bindings.push((g.count, opaque, binding));
            }
            let ranges: Vec<_> = bindings
                .iter()
                .map(|(count, opaque, binding)| (*count, *opaque, binding.as_ref()))
                .collect();
            let mut geom = RtScene::indexed_quad_groups(
                &mut this.gpu,
                positions,
                &mut this.quad_indices,
                attributes,
                &ranges,
                cull_back_faces,
            )?;
            geom.hit_record = first_record;
            this.geometries.insert(id, geom);
            Ok(id)
        })
    }

    fn store_geometry(&mut self, geometry: crate::raytracing::QuadTemplate) -> Result<RayGeometry> {
        let id = self.last_geometry.issue()?;
        self.geometries.insert(id, geometry);
        Ok(id)
    }
    /// 选择此几何在下次实例发布时使用的命中记录。已发布的 TLAS 及静态前缀保留原记录。
    pub fn set_geometry_hit_record(&mut self, id: RayGeometry, record: u32) -> Result<()> {
        let g = self
            .geometries
            .get_mut(&id)
            .ok_or(Error::InvalidInput("unknown geometry"))?;
        self.pipeline.check_hit_record(
            record
                .checked_add(g.record_count - 1)
                .ok_or(Error::InvalidInput("invalid SBT span"))?,
        )?;
        g.hit_record = record;
        Ok(())
    }
    /// 释放已撤下的几何。本会话中已释放或仍由当前场景引用的标识返回错误。
    pub fn release_geometry(&mut self, id: RayGeometry) -> Result<()> {
        if self.dynamic_geometry == Some(id)
            || self.prefix_ids.contains(&id)
            || self.scene.geometry_ids.contains(&id)
        {
            return Err(Error::InvalidInput("geometry still published"));
        }
        let retired = self
            .geometries
            .remove(&id)
            .ok_or(Error::InvalidInput("unknown geometry"))?;
        self.gpu.after_frame(move |s| retired.recycle(s));
        Ok(())
    }
    /// 为本会话创建实例展开计算管线。加载时可提前调用，之后所有实例发布复用该管线。
    pub fn prepare_instance_pipeline(&mut self) -> Result<()> {
        if self.expansion.is_none() {
            self.expansion = Some(crate::instances::Expansion::new(&self.gpu)?);
        }
        Ok(())
    }

    /// 撤下静态覆盖并释放本会话持有的所有区块几何，用于世界或配置重置。
    pub fn clear_geometry(&mut self) -> Result<()> {
        self.replace_instances(&[])?;
        self.dynamic_geometry = None;
        for (_, geometry) in self.geometries.drain() {
            self.gpu.retire(geometry);
        }
        self.prune_retired_maps();
        Ok(())
    }
    /// 设置下次设备端展开时使用的 Vulkan 实例掩码。默认 0xff，不修改已发布的实例。
    /// 仅限无光源模板，避免掩码与灯树不一致。未知句柄或发光模板保持原状。
    pub fn set_instance_mask(&mut self, id: RayGeometry, mask: u8) -> Result<()> {
        let g = self
            .geometries
            .get_mut(&id)
            .ok_or(Error::InvalidInput("unknown geometry"))?;
        if g.lights.is_some() {
            return Err(Error::InvalidInput("masked emitter"));
        }
        g.instance_mask = mask;
        Ok(())
    }

    /// 在设备端展开平移实例并发布 TLAS。每个模板只需保活一份 BLAS 与属性，无 GPU 回读。
    pub fn replace_translations(
        &mut self,
        templates: &[&crate::RayGeometry],
        placements: &[crate::Translation],
    ) -> Result<()> {
        self.replace_translations_and_dynamic(templates, placements, Default::default(), &[], &[])
    }

    /// 原子替换静态前缀和本帧动态流，只构建最终 TLAS。失败时保留旧场景和两级灯树。
    pub fn replace_translations_and_dynamic(
        &mut self,
        templates: &[&crate::RayGeometry],
        placements: &[crate::Translation],
        transforms: crate::InstanceTransforms,
        instance_data: &[u8],
        emission: &[f32],
    ) -> Result<()> {
        self.prepare(|this| {
            this.prepare_instance_pipeline()?;
            let expand = this.expansion.as_ref().unwrap();
            let geometries = templates
                .iter()
                .map(|id| {
                    this.geometries
                        .get(id)
                        .ok_or(Error::InvalidInput("unknown geometry"))
                })
                .collect::<Result<Vec<_>>>()?;
            let prefix = RtScene::prepare_static(&mut this.gpu, expand, &geometries, placements)?;
            let extra = this.dynamic_geometry.map(|id| (id, &this.geometries[&id]));
            let scene = RtScene::translated(
                &mut this.gpu,
                expand,
                this.templates.as_ref(),
                extra,
                transforms,
                instance_data,
                prefix.as_ref(),
            )?;
            let mut lights = Vec::new();
            for (i, placement) in placements.iter().enumerate() {
                if let Some(tree) = &geometries[placement.template as usize].lights {
                    lights.push(crate::lights::Placement::translated(
                        tree,
                        i,
                        placement.offset,
                        1.,
                    )?);
                }
            }
            let world = crate::lights::World::build(
                &mut this.gpu,
                this.light_builder.as_ref(),
                &lights,
                None,
            )?;
            let dynamic = crate::lights::dynamic(
                this.templates.as_ref(),
                extra.map(|(_, geometry)| geometry),
                transforms,
                emission,
                placements.len(),
            )?;
            let dynamic_world = crate::lights::World::build(
                &mut this.gpu,
                this.light_builder.as_ref(),
                &dynamic,
                world.as_ref(),
            )?;
            this.install_static_lights(world);
            this.dynamic_lights = dynamic_world;
            this.bind_scene(scene, transforms.len() != 0);
            if let Some(old) = std::mem::replace(&mut this.prefix, prefix) {
                this.gpu.after_frame(move |s| {
                    s.put(old.instances.into_inner());
                    s.put(old.hits.into_inner());
                });
            }
            this.prefix_ids = templates.iter().map(|id| **id).collect();
            Ok(())
        })
    }

    /// 显式构建新模板代。构建器借用会话，放弃构建的候选资源在帧完成后释放。
    pub fn begin_templates(&mut self) -> TemplateBuilder<'_> {
        TemplateBuilder {
            dispatch: self,
            geometry: Vec::new(),
            skins: Vec::new(),
        }
    }
    /// 静态平移流之后追加动态姿态，GPU 实例顺序与三段变换的顺序一致。
    /// binding 3 为本次发布的应用数据。构建失败保留上一套 TLAS 和绑定。
    pub fn replace_dynamic(
        &mut self,
        transforms: crate::InstanceTransforms,
        instance_data: &[u8],
    ) -> Result<()> {
        self.replace_dynamic_lit(transforms, instance_data, &[])
    }
    /// 选择普通模板目录之后的一个临时模板。已提交 TLAS 保有原几何，直至发布下一帧。
    pub fn set_dynamic_geometry(&mut self, geometry: Option<RayGeometry>) -> Result<()> {
        if geometry.is_some_and(|id| !self.geometries.contains_key(&id)) {
            return Err(Error::InvalidInput("unknown dynamic geometry"));
        }
        self.dynamic_geometry = geometry;
        Ok(())
    }
    /// 在发布同一 TLAS 时选择动态发光实例。倍率按三段姿态顺序排列，零值排除该实例；
    /// 空切片使用 1。静态发光覆盖由上一次 replace_translations 确定。
    pub fn replace_dynamic_lit(
        &mut self,
        transforms: crate::InstanceTransforms,
        instance_data: &[u8],
        emission: &[f32],
    ) -> Result<()> {
        self.prepare(|this| {
            this.prepare_instance_pipeline()?;
            let extra = this.dynamic_geometry.map(|id| (id, &this.geometries[&id]));
            let scene = RtScene::translated(
                &mut this.gpu,
                this.expansion.as_ref().unwrap(),
                this.templates.as_ref(),
                extra,
                transforms,
                instance_data,
                this.prefix.as_ref(),
            )?;
            let base = this.prefix.as_ref().map_or(0, |p| p.count as usize);
            let dynamic = crate::lights::dynamic(
                this.templates.as_ref(),
                extra.map(|(_, geometry)| geometry),
                transforms,
                emission,
                base,
            )?;
            let next_lights = crate::lights::World::build(
                &mut this.gpu,
                this.light_builder.as_ref(),
                &dynamic,
                this.static_lights.as_ref(),
            )?;
            if let Some(old) = std::mem::replace(&mut this.dynamic_lights, next_lights) {
                this.gpu.retire(old);
            }
            this.bindings_dirty = true;
            this.bind_scene(scene, transforms.len() != 0);
            Ok(())
        })
    }

    /// 从当前会话的几何重建 TLAS。绑定 4 为按实例顺序排列的 64 位属性地址表。
    pub fn replace_instances(
        &mut self,
        instances: &[(&crate::RayGeometry, [f32; 12])],
    ) -> Result<()> {
        self.prepare(|this| {
            let geometry = instances
                .iter()
                .map(|(id, t)| {
                    this.geometries
                        .get(id)
                        .map(|g| (g, *t))
                        .ok_or(Error::InvalidInput("unknown geometry"))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut scene = RtScene::from_geometry(&mut this.gpu, &geometry)?;
            scene.geometry_ids = instances.iter().map(|(id, _)| **id).collect();
            let mut lights = Vec::new();
            for (i, (g, t)) in geometry.iter().enumerate() {
                if let Some(tree) = &g.lights {
                    lights.push(crate::lights::Placement::new(tree, i, *t, 1.)?);
                }
            }
            let world = crate::lights::World::build(
                &mut this.gpu,
                this.light_builder.as_ref(),
                &lights,
                None,
            )?;
            if let Some(old) = this.static_lights.take() {
                this.gpu.retire(old);
            }
            if let Some(old) = std::mem::replace(&mut this.dynamic_lights, world) {
                this.gpu.retire(old);
            }
            this.bindings_dirty = true;
            this.bind_scene(scene, false);
            if let Some(old) = this.prefix.take() {
                this.gpu.retire(old);
            }
            this.prefix_ids.clear();
            Ok(())
        })
    }

    fn bind_scene(&mut self, scene: RtScene, uses_templates: bool) {
        self.scene_uses_templates = uses_templates;
        self.bindings_dirty = true;
        let old = std::mem::replace(&mut self.scene, scene);
        self.gpu.after_frame(move |s| old.recycle(s));
    }

    /// 返回渲染器是否因窗口尺寸为零而暂停绘制。
    pub fn is_minimized(&self) -> bool {
        self.minimized
    }

    /// 发布一份代内只读的着色资源。返回设备地址，有效至下次成功替换或会话销毁。
    pub fn replace_shader_resources(&mut self, bytes: &[u8]) -> Result<u64> {
        self.prepare(|this| {
            if bytes.is_empty() {
                return Err(Error::InvalidInput("empty shader resources"));
            }
            let next = Buffer::upload(
                &mut this.gpu,
                bytes,
                vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | vk::BufferUsageFlags::STORAGE_BUFFER,
            )?;
            let address = next.address();
            if let Some(old) = this.shader_resources.replace(next) {
                this.gpu.retire(old);
            }
            Ok(address)
        })
    }

    /// 安装本会话独占的只读表：绑定 18 为 f32 数组，19 为 RGBA16F 三维纹理，20 为线性夹取 sampler。
    /// size 按 x、y、z 排列，x 连续，z 至少为 2；着色器应使用 SampleLevel(..., 0)。
    /// 替换成功前旧表保持有效，在途帧结束后才更新描述符；失败时保留旧表。
    pub fn set_shader_tables(
        &mut self,
        scalars: &[f32],
        size: [u32; 3],
        rgba16: &[u8],
    ) -> Result<()> {
        self.prepare(|this| {
            let tables =
                crate::shader_tables::ShaderTables::new(&mut this.gpu, scalars, size, rgba16)?;
            if let Some(old) = this.shader_tables.replace(tables) {
                this.gpu.retire(old);
            }
            this.bindings_dirty = true;
            Ok(())
        })
    }

    /// 安装会话独占的光谱资源；绑定21/22/23/24为RGBA32F D3、常量表、线性sampler、RGBA32F D2。
    /// lookup按行保存只读采样表，x连续；调用方以texel中心隔离各行，避免跨表插值。
    /// 资源更新在在途帧完成后发布；替换失败保留旧资源，不影响绑定 18..20 的能量表。
    pub fn set_spectrum_tables(
        &mut self,
        observer: &[f32],
        size: [u32; 3],
        rgba32: &[u8],
        lookup: ([u32; 2], &[u8]),
    ) -> Result<()> {
        self.prepare(|this| {
            let tables = crate::spectrum_tables::SpectrumTables::new(
                &mut this.gpu,
                observer,
                size,
                rgba32,
                lookup,
            )?;
            if let Some(old) = this.spectrum_tables.replace(tables) {
                this.gpu.retire(old);
            }
            this.bindings_dirty = true;
            Ok(())
        })
    }

    /// 分配由本会话独占的跨帧读写区。地址有效至下一次成功分配或会话销毁。
    /// 调用者按自己的分辨率分配并初始化；每次光追提交前同步上一帧的读写。
    pub fn allocate_shader_history(&mut self, bytes: u64) -> Result<u64> {
        self.complete_frame()?;
        if self.pipeline.bands.is_some() {
            return Err(Error::InvalidInput("banded rays own their workspace"));
        }
        let next =
            Self::shader_workspace(&self.gpu, &self.pipeline, self.aabb_query.as_ref(), bytes)?;
        let address = next.address();
        self.shader_history = Some(next);
        Ok(address)
    }

    fn shader_workspace(
        gpu: &Gpu,
        pipeline: &RtPipeline,
        query: Option<&crate::raytracing::AabbQuery>,
        bytes: u64,
    ) -> Result<Buffer> {
        if bytes == 0 {
            return Err(Error::InvalidInput("empty shader history"));
        }
        if !pipeline.following.is_empty() {
            let limit = unsafe { gpu.instance.get_physical_device_properties(gpu.physical) }
                .limits
                .max_storage_buffer_range;
            if bytes > u64::from(limit) {
                return Err(Error::InvalidInput(
                    "ray pass workspace exceeds maxStorageBufferRange",
                ));
            }
        }
        let mut usage =
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS;
        if let Some(query) = query {
            if bytes < query.workspace_end() {
                return Err(Error::InvalidInput(
                    "shader history does not contain the AABB table",
                ));
            }
            usage |= vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR;
        }
        let next = Buffer::new(gpu, bytes, usage, false)?;
        if !pipeline.following.is_empty() {
            let info = [vk::DescriptorBufferInfo::default()
                .buffer(next.raw)
                .range(bytes)];
            let write = vk::WriteDescriptorSet::default()
                .dst_set(pipeline.set)
                .dst_binding(10)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&info);
            unsafe { gpu.device.update_descriptor_sets(&[write], &[]) };
        }
        Ok(next)
    }

    /// 在原生测光 HDR 上临时使用带 AABB 查询的多阶段程序。要求相同场景布局和同序的 SBT 键。
    /// 等待在途帧，成功后由调用方重启累积。失败保留原程序、参数与工作区。不可嵌套。
    pub fn begin_query_pipeline(
        &mut self,
        program: RayProgramVariants<'_>,
        any_hit: Option<&[u8]>,
        transform: drt::DisplayTransform,
        uniform_bytes: usize,
        workspace_bytes: u64,
    ) -> Result<()> {
        let Some((offset, capacity)) = program.aabb_query else {
            return Err(Error::InvalidInput("missing query table"));
        };
        if !self.gpu.ray_query
            || self.aabb_query.is_some()
            || self.meter.is_none()
            || self.film.format != vk::Format::R32G32B32A32_SFLOAT
            || self.swapchain.is_some()
            || self.opaque != any_hit.is_none()
            || program.hit_constants.len().max(1) != self.pipeline.hit_count as usize
            || program.guides.is_some()
            || uniform_bytes == 0
        {
            return Err(Error::InvalidInput("incompatible query pipeline"));
        }
        self.complete_frame()?;
        self.prepare(|this| {
            let params = Buffer::resident(
                &this.gpu,
                uniform_bytes as u64,
                vk::BufferUsageFlags::UNIFORM_BUFFER,
            )?;
            let pipeline = RtPipeline::new(
                &mut this.gpu,
                &program,
                any_hit,
                Some(metered_display(transform, false)),
                true,
                false,
            )?;
            let query = crate::raytracing::AabbQuery::new(&mut this.gpu, offset, capacity)?;
            query.bind(&this.gpu, pipeline.set);
            // 行带只保存单轮临时数据。恢复管线后按实际尺寸重新准备。
            if this.pipeline.bands.is_some() {
                this.shader_history = None;
            }
            let history =
                Self::shader_workspace(&this.gpu, &pipeline, Some(&query), workspace_bytes)?;
            this.suspended = Some(Box::new(SuspendedTrace {
                pipeline: std::mem::replace(&mut this.pipeline, pipeline),
                params: std::mem::replace(&mut this.params, params),
                history: this.shader_history.replace(history),
                single_pass: std::mem::replace(&mut this.single_pass, false),
                pre_trace_enabled: std::mem::replace(&mut this.pre_trace_enabled, true),
            }));
            this.aabb_query = Some(query);
            this.bindings_dirty = true;
            Ok(())
        })
    }

    /// 在已安装的临时查询程序上切换容量。保留着色器与 SBT，仅采用计划中的派发尺寸和 AABB 布局。
    /// 等待成功后先释放旧工作区，再按实际可用显存规划，避免两档同时驻留。计划或分配失败时
    /// 恢复挂起的原程序。调用方必须同时替换着色器参数并重启累积。
    pub fn resize_query_workspace<'a, T>(
        &mut self,
        plan: impl FnOnce(QueryLimits<'_>) -> Result<(RayProgramVariants<'a>, u64, T)>,
    ) -> Result<T> {
        if self.suspended.is_none() || self.aabb_query.is_none() {
            return Err(Error::InvalidInput("no temporary query pipeline"));
        }
        self.complete_frame()?;
        self.aabb_query
            .take()
            .unwrap()
            .release_after_frame(&mut self.gpu);
        self.shader_history = None;
        let result = self.prepare(|this| {
            let (program, bytes, value) = plan(this.query_limits()?)?;
            let (offset, count) = program
                .aabb_query
                .ok_or(Error::InvalidInput("missing query table"))?;
            RtPipeline::check_extents(&this.gpu, &program)?;
            if program.following_extents != this.pipeline.following_extents {
                return Err(Error::InvalidInput(
                    "workspace resize cannot replace ray schedule",
                ));
            }
            let query = crate::raytracing::AabbQuery::new(&mut this.gpu, offset, count)?;
            let history = Self::shader_workspace(&this.gpu, &this.pipeline, Some(&query), bytes)?;
            query.bind(&this.gpu, this.pipeline.set);
            this.aabb_query = Some(query);
            this.shader_history = Some(history);
            this.pipeline.main_extent = program
                .main_extent
                .map(|[width, height]| vk::Extent2D { width, height });
            this.bindings_dirty = true;
            Ok(value)
        });
        if result.is_err() {
            self.end_query_pipeline()?;
        }
        result
    }

    /// 等待查询帧完成后恢复原程序。失败时保留查询模式。尺寸改变后调用方须重配分辨率相关工作区。
    pub fn end_query_pipeline(&mut self) -> Result<()> {
        self.complete_frame()?;
        let saved = self
            .suspended
            .take()
            .ok_or(Error::InvalidInput("no suspended pipeline"))?;
        self.gpu.retire((
            std::mem::replace(&mut self.pipeline, saved.pipeline),
            std::mem::replace(&mut self.params, saved.params),
        ));
        // 与原地改档一致。只有实例初始化上传可能仍在待提交批次中。
        self.shader_history = saved.history;
        if let Some(query) = self.aabb_query.take() {
            query.release_after_frame(&mut self.gpu);
        }
        self.single_pass = saved.single_pass;
        self.pre_trace_enabled = saved.pre_trace_enabled;
        self.bindings_dirty = true;
        Ok(())
    }

    /// 返回每轮重建使用的专用 BLAS、TLAS、实例和 scratch 缓冲大小。
    pub fn aabb_query_bytes(&self) -> u64 {
        self.aabb_query
            .as_ref()
            .map_or(0, crate::raytracing::AabbQuery::bytes)
    }

    /// 显式开启/关闭 GPU 阶段计时；切换前等待上一帧，默认关闭，不需要管理员权限。
    pub fn set_stage_timing(&mut self, enabled: bool) -> Result<()> {
        self.complete_frame()?;
        if enabled && self.stage_timer.is_none() {
            self.stage_timer = Some(crate::timing::Timer::new(&self.gpu)?);
        }
        if !enabled && let Some(timer) = self.stage_timer.take() {
            unsafe { self.gpu.device.destroy_query_pool(timer.pool, None) };
        }
        Ok(())
    }
    /// 等待已提交帧后读回八个时间戳；不触发额外 GPU 提交。
    pub fn read_stage_timing(&self) -> Result<crate::GpuStageTimes> {
        self.wait_for_frame()?;
        self.stage_timer
            .as_ref()
            .ok_or(Error::InvalidInput("stage timing disabled"))?
            .read(&self.gpu)
    }

    /// 等待上一帧的 GPU 工作完成。
    pub fn wait_for_frame(&self) -> Result<()> {
        if !self.in_flight {
            return Ok(());
        }
        unsafe {
            self.gpu
                .device
                .wait_for_fences(&[self.fence], true, u64::MAX)?;
        }
        Ok(())
    }

    /// 取走正常提交路径累计的前帧 fence 等待时间，查询本身不会等待设备。
    #[cfg(feature = "frame-timing")]
    pub fn take_fence_wait(&mut self) -> std::time::Duration {
        std::mem::take(&mut self.fence_wait)
    }

    /// 等待上一帧并回收其提交资源。已通过 fence 的资源在返回前释放，尚未提交的工作保持不变。
    pub fn complete_frame(&mut self) -> Result<()> {
        if self.in_flight {
            #[cfg(feature = "frame-timing")]
            let start = std::time::Instant::now();
            self.wait_for_frame()?;
            #[cfg(feature = "frame-timing")]
            {
                self.fence_wait += start.elapsed();
            }
            self.in_flight = false;
            #[cfg(feature = "overlay")]
            if let Some(overlay) = &mut self.overlay {
                overlay.completed();
            }
            self.previous.recycle(&self.gpu);
        }
        Ok(())
    }

    /// 为无窗口会话安装可切换的全分辨率 RGBA32F 离线管线，失败时原管线可继续使用。
    /// 两套程序必须共享 uniform、几何、属性布局和同序的 SBT 命中键。场景与曝光历史始终只有一份。
    #[cfg(all(windows, feature = "streamline"))]
    pub fn install_native_pipeline(
        &mut self,
        program: RayProgramVariants<'_>,
        any_hit: Option<&[u8]>,
        transform: drt::DisplayTransform,
    ) -> Result<()> {
        if self.alternate.is_some()
            || self.swapchain.is_some()
            || self.aabb_query.is_some()
            || self.opaque != any_hit.is_none()
            || program.hit_constants.len().max(1) != self.pipeline.hit_count as usize
            || (!program.following.is_empty() && program.bands.is_none())
            || program.guides.is_some()
        {
            return Err(Error::InvalidInput("incompatible native pipeline"));
        }
        self.prepare(|this| {
            let pipeline = RtPipeline::new(
                &mut this.gpu,
                &program,
                any_hit,
                Some(metered_display(transform, false)),
                true,
                false,
            )?;
            this.alternate = Some(Box::new(Alternate {
                native: false,
                realtime_format: this.film.format,
                pipeline,
                reconstruction: None,
            }));
            Ok(())
        })
    }

    /// 切换离线 HDR 和实时管线。完成在途帧后按需替换 film，关闭泛光，调用方须重置累积和 RR 历史。
    /// 失败保留当前模式。切回多路径前须按当前尺寸重新准备工作区。
    #[cfg(all(windows, feature = "streamline"))]
    pub fn set_native_pipeline(&mut self, native: bool) -> Result<()> {
        if self.suspended.is_some() || self.alternate.is_none() {
            return Err(Error::InvalidInput("missing native pipeline"));
        }
        let other = self.alternate.as_ref().expect("installed pipeline");
        if native == other.native {
            return Ok(());
        }
        let format = if native {
            vk::Format::R32G32B32A32_SFLOAT
        } else {
            other.realtime_format
        };
        self.complete_frame()?;
        self.prepare(|this| {
            if this.film.format != format {
                let next = Film::new(
                    &mut this.gpu,
                    this.film.extent,
                    format,
                    true,
                    this.film.composite.is_some(),
                )?;
                #[cfg(feature = "overlay")]
                if let Some(overlay) = &mut this.overlay {
                    overlay.detach();
                }
                #[cfg(feature = "circular-bloom")]
                {
                    this.bloom_enabled = false;
                    this.bloom = None;
                }
                this.gpu.retire(std::mem::replace(&mut this.film, next));
            }
            this.shader_history = None;
            let other = this.alternate.as_mut().expect("installed pipeline");
            other.native = native;
            std::mem::swap(&mut this.pipeline, &mut other.pipeline);
            std::mem::swap(&mut this.reconstruction, &mut other.reconstruction);
            this.single_pass = false;
            this.bindings_dirty = true;
            Ok(())
        })
    }

    /// 按当前 HDR 输出尺寸和选定档位配置七输入 RR，返回 SDK 输入尺寸。
    /// # Safety
    /// 调用方独占进程 Streamline 生命周期；借入的设备必须启用 DEVICE_EXTENSIONS 及对应特性。
    #[cfg(all(windows, feature = "streamline"))]
    pub unsafe fn prepare_reconstruction(
        &mut self,
        app: streamline::Application<'_>,
        quality: streamline::Quality,
    ) -> Result<[u32; 2]> {
        if self.film.format != vk::Format::R16G16B16A16_SFLOAT {
            return Err(Error::InvalidInput("RR requires reconstruction output"));
        }
        let extent = self.film.extent;
        if self
            .reconstruction
            .as_ref()
            .is_none_or(|rr| !rr.matches(extent, quality))
        {
            self.complete_frame()?;
            if self.reconstruction.is_none() {
                self.reconstruction =
                    Some(unsafe { crate::reconstruction::Reconstruction::new(&self.gpu, app)? });
            }
            self.reconstruction.as_mut().unwrap().configure(
                &self.gpu,
                self.pipeline.set,
                extent,
                quality,
            )?;
        }
        let rr = self.reconstruction.as_ref().unwrap();
        let input = rr.input()?;
        Ok([input.width, input.height])
    }
    /// 诊断读回当前 RR 输入分辨率的主运动与镜面运动，两个连续的 RG32F 平面。
    #[cfg(all(windows, feature = "streamline"))]
    pub fn read_reconstruction_motion(&mut self) -> Result<Vec<u8>> {
        self.read_reconstruction_planes(crate::reconstruction::Readback::Motion)
    }
    /// 诊断读回降噪前的 RR 原始颜色输入，左上原点、线性 BT.2020 RGBA16F；尺寸等于 RR 输入。
    #[cfg(all(windows, feature = "streamline"))]
    pub fn read_reconstruction_noisy(&mut self) -> Result<Vec<u8>> {
        self.read_reconstruction_planes(crate::reconstruction::Readback::Noisy)
    }
    #[cfg(all(windows, feature = "streamline"))]
    fn read_reconstruction_planes(
        &mut self,
        kind: crate::reconstruction::Readback,
    ) -> Result<Vec<u8>> {
        self.complete_frame()?;
        let rr = self
            .reconstruction
            .as_ref()
            .ok_or(Error::InvalidInput("missing RR session"))?;
        let size = rr.input()?;
        let readback = Buffer::new(
            &self.gpu,
            u64::from(size.width) * u64::from(size.height) * kind.bytes_per_pixel(),
            vk::BufferUsageFlags::TRANSFER_DST,
            true,
        )?;
        rr.copy_readback(&mut self.gpu, &readback, kind)?;
        self.gpu
            .submit_commands(&mut self.previous, None, self.fence, None)?;
        self.in_flight = true;
        if let Err(e) = self.complete_frame() {
            self.gpu.retire(readback);
            return Err(e);
        }
        readback.read()
    }

    /// 设置下一次提交使用的相机常量。图像与 command 由会话在录制时绑定。
    #[cfg(all(windows, feature = "streamline"))]
    pub fn set_reconstruction_frame(&mut self, frame: streamline::Frame) -> Result<()> {
        self.reconstruction
            .as_mut()
            .ok_or(Error::InvalidInput("RR is not configured"))?
            .frame = Some(frame);
        Ok(())
    }

    /// 在本队列生成当前观察高度和太阳仰角的 SkyView。返回参数、映射及 log RGB 像素的设备地址。
    /// 首次调用在本设备求解完整四维多重散射并等待完成；后续仅更新观察者缓存。
    #[cfg(feature = "atmosphere")]
    pub fn sky_view(&mut self, height_km: f32, elevation: f32) -> Result<(u64, u64, u64)> {
        self.sky_view_impl(height_km, elevation, false)
    }

    /// 生成新拟合四节点的原生SkyView；返回参数、映射与一组float4地址。
    /// 启动时完整求解多重散射；地址由本会话独占，下一次更新前有效。
    #[cfg(feature = "atmosphere")]
    pub fn sky_view_spectrum(
        &mut self,
        height_km: f32,
        elevation: f32,
    ) -> Result<(u64, u64, [u64; 1])> {
        if !height_km.is_finite()
            || !(0.0..=36000.).contains(&height_km)
            || !(-std::f32::consts::FRAC_PI_2..=std::f32::consts::FRAC_PI_2).contains(&elevation)
        {
            return Err(Error::InvalidInput("invalid SkyView observer"));
        }
        if let Some(groups) = self.spectral_sky.as_ref().filter(|s| {
            s.iter()
                .all(|g| g.key == Some((height_km, elevation, true)))
        }) {
            let (params, mapping, low) = groups[0].addresses();
            return Ok((params, mapping, [low]));
        }
        self.initialize_atmosphere()?;
        self.prepare(|this| {
            let groups = this.spectral_sky.as_mut().unwrap();
            for sky in groups.iter_mut() {
                if sky.key != Some((height_km, elevation, true)) {
                    sky.update(&mut this.gpu, height_km, elevation, true)?;
                }
            }
            let (params, mapping, low) = groups[0].addresses();
            Ok((params, mapping, [low]))
        })
    }

    #[cfg(feature = "atmosphere")]
    fn sky_view_impl(
        &mut self,
        height_km: f32,
        elevation: f32,
        spectral: bool,
    ) -> Result<(u64, u64, u64)> {
        if !height_km.is_finite()
            || !(0.0..=36000.).contains(&height_km)
            || !(-std::f32::consts::FRAC_PI_2..=std::f32::consts::FRAC_PI_2).contains(&elevation)
        {
            return Err(Error::InvalidInput("invalid SkyView observer"));
        }
        if let Some(sky) = self
            .sky
            .as_ref()
            .filter(|s| s.key == Some((height_km, elevation, spectral)))
        {
            return Ok(sky.addresses());
        }
        self.initialize_legacy_atmosphere()?;
        self.prepare(|this| {
            let sky = this.sky.as_mut().unwrap();
            sky.update(&mut this.gpu, height_km, elevation, spectral)?;
            Ok(sky.addresses())
        })
    }

    /// 在当前设备对四个波段完成八轮完整大气求解，等待完成并释放初始化临时资源。
    /// 一个float4组由会话独占，后续相机/太阳变化只更新SkyView；设备初始化失败后须结束会话。
    #[cfg(feature = "atmosphere")]
    pub fn initialize_atmosphere(&mut self) -> Result<()> {
        if self
            .spectral_sky
            .as_ref()
            .is_none_or(|s| s.iter().any(|g| g.tau.is_empty()))
        {
            self.complete_frame()?;
            self.prepare(|this| {
                if this.spectral_sky.is_none() {
                    let low = crate::sky::Sky::new_spectral(&mut this.gpu, 0)?;
                    this.spectral_sky = Some([low]);
                    this.bindings_dirty = true;
                }
                Ok(())
            })?;
            self.gpu
                .submit_commands(&mut self.previous, None, self.fence, None)?;
            self.in_flight = true;
            self.complete_frame()?;
            for group in self.spectral_sky.as_mut().unwrap() {
                group.finish_initialization()?;
            }
        }
        Ok(())
    }

    // 旧RGB参考接口独立持有原四节点标定；新原生谱路径不创建这一组资源。
    #[cfg(feature = "atmosphere")]
    fn initialize_legacy_atmosphere(&mut self) -> Result<()> {
        if self.sky.as_ref().is_none_or(|s| s.tau.is_empty()) {
            self.complete_frame()?;
            self.prepare(|this| {
                if this.sky.is_none() {
                    this.sky = Some(crate::sky::Sky::new(&mut this.gpu)?);
                }
                Ok(())
            })?;
            self.gpu
                .submit_commands(&mut self.previous, None, self.fence, None)?;
            self.in_flight = true;
            self.complete_frame()?;
            self.sky.as_mut().unwrap().finish_initialization()?;
        }
        Ok(())
    }

    /// 当前四波段太阳盘辐亮度，返回一组四通道；与原生SkyView使用同一物理源和tau。
    /// 须先初始化大气；保留完整原生谱，不经过颜色矩阵。
    #[cfg(feature = "atmosphere")]
    pub fn sky_sun_spectrum(&self, height_km: f32, mu: f32, scale: f32) -> Result<[[f32; 4]; 1]> {
        let groups = self
            .spectral_sky
            .as_ref()
            .filter(|s| s.iter().all(|g| !g.tau.is_empty()))
            .ok_or(Error::InvalidInput("spectral sky is not initialized"))?;
        Ok(std::array::from_fn(|g| {
            groups[g].sun_spectrum(height_km, mu, scale)
        }))
    }

    /// 调整渲染目标尺寸，零尺寸时暂停绘制。
    pub fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        self.prepare(|this| {
            this.minimized = size.width == 0 || size.height == 0;
            if this.minimized {
                return Ok(());
            }
            if this.swapchain.is_some() {
                unsafe {
                    this.gpu.device.queue_wait_idle(this.gpu.queue)?;
                }
            }
            #[cfg(feature = "overlay")]
            if this.swapchain.is_none() && this.overlay.is_some() {
                // 离屏目标没有上面的呈现队列等待，拆下帧缓冲前必须完成旧绘制。
                this.complete_frame()?;
            }
            // 先移除旧 swapchain，避免在同一 surface 上留两个未 retired 的 swapchain。
            this.swapchain = None;
            let windowed = this.gpu.window.is_some();
            let (film, swap) = create_render_targets(
                &mut this.gpu,
                size,
                windowed,
                this.film.format,
                this.film.display.is_some(),
                this.film.composite.is_some(),
            )?;
            #[cfg(feature = "overlay")]
            if let Some(overlay) = &mut this.overlay {
                overlay.detach();
                overlay.discard();
            }
            this.gpu.retire(std::mem::replace(&mut this.film, film));
            this.swapchain = swap;
            this.bindings_dirty = true;
            Ok(())
        })
    }

    /// 使用本帧的 uniform 字节提交渲染，返回是否已绘制。
    pub fn submit(&mut self, uniforms: &[u8]) -> Result<FrameStatus> {
        self.submit_frame(uniforms, None, None)
    }

    /// 使用宿主的单调时钟绘制。离线序列可按影片帧时间更新曝光，跳过的提交不推进历史。
    /// 同一曝光历史应始终使用同一时钟原点。时间倒退返回错误。
    pub fn submit_at(&mut self, uniforms: &[u8], now: std::time::Duration) -> Result<FrameStatus> {
        self.submit_frame(uniforms, None, Some(now))
    }

    /// 修改自动曝光强度与 SDR 显示设置。0 关闭自动测光，手动倍率继续作用于显示。
    /// 适用于 RayOutput::AutoExposure 或 Reconstruction 会话。失败保留先前设置。
    pub fn set_exposure(
        &mut self,
        settings: drt::PrimeDrtSettings,
        auto_exposure_strength: f32,
    ) -> Result<()> {
        let meter = self
            .meter
            .as_mut()
            .ok_or(Error::InvalidInput("output has no exposure meter"))?;
        meter
            .timeline
            .set_auto_exposure_strength(auto_exposure_strength)?;
        meter.prime = settings.prepare(1.0).expect("valid SDR headroom");
        Ok(())
    }

    /// 更新自动曝光／RR 会话的 SDR 显示参数，保留测光强度及适应历史。
    /// 不重建管线或重置渲染历史；无测光器时返回错误且不修改状态。
    pub fn set_display_settings(&mut self, settings: drt::PrimeDrtSettings) -> Result<()> {
        let meter = self
            .meter
            .as_mut()
            .ok_or(Error::InvalidInput("output has no exposure meter"))?;
        meter.prime = settings.prepare(1.0).expect("valid SDR headroom");
        Ok(())
    }

    /// 复用最后一次成功提交的测光。冷启动时先测量一次，跳帧不消耗首帧。
    pub fn freeze_exposure(&mut self, frozen: bool) {
        if let Some(meter) = &mut self.meter {
            meter.frozen = frozen;
        }
    }

    /// 从下一次录制起改用单次派发，或恢复完整序列。失败时原选择不变。
    /// 已提交的命令继续使用原管线。调用方负责重置历史，并在恢复多次派发前准备工作区。
    pub fn set_single_pass(&mut self, enabled: bool) -> Result<()> {
        if enabled && self.pipeline.single.is_none() {
            return Err(Error::InvalidInput("single-pass alternative unavailable"));
        }
        self.single_pass = enabled;
        Ok(())
    }

    /// 启停 Guide 后的独立光追通道，不清空应用的累积或 RR 历史。
    pub fn set_pre_trace_enabled(&mut self, enabled: bool) {
        self.pre_trace_enabled = enabled;
    }

    /// 准备本通道逐像素的独占 BDA 工作区并返回地址。RR 按输入尺寸分配；仅在容量不足时增长。
    /// 调用方在本帧 uniform 中传递地址，按相同的像素步长访问；新帧须覆写使用的全部记录。
    /// 无通道或关闭时返回零。旧分配随前次提交保活；地址不能跨重新准备或会话释放保存。
    pub fn prepare_pre_trace_storage(&mut self, bytes_per_pixel: u32) -> Result<u64> {
        if self.pipeline.pre_trace.is_none() || !self.pre_trace_enabled {
            return Ok(0);
        }
        if bytes_per_pixel == 0 {
            return Err(Error::InvalidInput("zero pre-trace record size"));
        }
        let extent = self.film.extent;
        #[cfg(all(windows, feature = "streamline"))]
        let extent = self
            .reconstruction
            .as_ref()
            .map(|rr| rr.input())
            .transpose()?
            .unwrap_or(extent);
        let bytes = u64::from(extent.width)
            .checked_mul(u64::from(extent.height))
            .and_then(|n| n.checked_mul(u64::from(bytes_per_pixel)))
            .ok_or(Error::InvalidInput("pre-trace storage size overflow"))?;
        if self
            .pre_trace_storage
            .as_ref()
            .is_none_or(|b| b.size < bytes)
        {
            let buffer = Buffer::resident(
                &self.gpu,
                bytes,
                vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            )?;
            if let Some(old) = self.pre_trace_storage.replace(buffer) {
                self.gpu.retire(old);
            }
        }
        Ok(self
            .pre_trace_storage
            .as_ref()
            .expect("prepared pre-trace storage")
            .address())
    }

    /// 启停显示前的快速圆孔泛光。默认关闭，适用于带显示转换的 RGBA32F／RR RGBA16F 输出。
    /// 不改变原始 HDR、时序历史及测光适应；工作纹理仅在首次使用或尺寸变化时分配。
    /// 创建失败保留原状态，关闭后保留工作区供再次启用；会话释放前须完成 GPU 提交。
    #[cfg(feature = "circular-bloom")]
    pub fn set_circular_bloom(&mut self, enabled: bool) -> Result<()> {
        if enabled == self.bloom_enabled {
            return Ok(());
        }
        if enabled {
            if self.film.display.is_none()
                || !matches!(
                    self.film.format,
                    vk::Format::R32G32B32A32_SFLOAT | vk::Format::R16G16B16A16_SFLOAT
                )
            {
                return Err(Error::InvalidInput(
                    "circular bloom requires an HDR display output",
                ));
            }
            if self.bloom.is_none() {
                self.bloom = Some(crate::bloom::Bloom::new(&self.gpu, self.film.format)?);
            }
        }
        self.bloom_enabled = enabled;
        self.bindings_dirty = true;
        Ok(())
    }

    #[cfg(feature = "circular-bloom")]
    fn prepare_bloom(&mut self) -> Result<()> {
        if self.bloom_enabled {
            self.bindings_dirty |= self.bloom.as_mut().expect("enabled bloom").prepare(
                &mut self.gpu,
                self.film.extent,
                self.film.color.view,
                self.film.format,
            )?;
        }
        Ok(())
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
        unsafe { self.submit_to_atlases(uniforms, target, [atlas_view; 3], depth) }
    }

    /// 以 binding 6、7、8 借用三个宿主图集。
    /// # Safety
    /// 每个图集及附件须满足 [`Self::submit_to_image_with_depth`] 的布局和同步契约。
    pub unsafe fn submit_to_atlases(
        &mut self,
        uniforms: &[u8],
        target: u64,
        atlases: [u64; 3],
        depth: Option<(u64, f32)>,
    ) -> Result<FrameStatus> {
        if depth.is_some_and(|(image, value)| image == 0 || !(0.0..=1.0).contains(&value)) {
            return Err(Error::InvalidInput("invalid host depth clear"));
        }
        if target == 0
            || atlases.contains(&0)
            || (self.film.display.is_none() && self.film.format != vk::Format::R8G8B8A8_UNORM)
        {
            return Err(Error::InvalidInput("missing host images"));
        }
        self.submit_frame(
            uniforms,
            Some(HostImages {
                color: vk::Image::from_raw(target),
                atlases: atlases.map(vk::ImageView::from_raw),
                depth_clear: depth.map(|(image, value)| (vk::Image::from_raw(image), value)),
            }),
            None,
        )
    }

    fn bind_atlases(&self, views: [vk::ImageView; 3]) {
        unsafe {
            let infos = views.map(|view| {
                vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(vk::ImageLayout::GENERAL)
            });
            let writes: [_; 3] = std::array::from_fn(|i| {
                vk::WriteDescriptorSet::default()
                    .dst_set(self.pipeline.set)
                    .dst_binding(6 + i as u32)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(std::slice::from_ref(&infos[i]))
            });
            self.gpu.device.update_descriptor_sets(&writes, &[]);
        }
    }

    /// 上传 RGBA8 图集，将同一视图绑定到 6、7、8。会话持有图像，替换前等待在途帧。
    pub fn set_shared_atlas(&mut self, width: u32, height: u32, pixels: &[u8]) -> Result<()> {
        self.prepare(|this| {
            if width == 0
                || height == 0
                || (width as u64 * height as u64).checked_mul(4) != Some(pixels.len() as u64)
            {
                return Err(Error::InvalidInput("invalid RGBA8 atlas size"));
            }
            let gpu = &mut this.gpu;
            let extent = vk::Extent2D { width, height };
            let image = Image::new(
                gpu,
                extent,
                vk::Format::R8G8B8A8_UNORM,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            )?;
            let staging = gpu.input(pixels, 4)?;
            gpu.record(|gpu, cmd| unsafe {
                let transfer = (
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_WRITE,
                );
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    (
                        vk::PipelineStageFlags::TOP_OF_PIPE,
                        vk::AccessFlags::empty(),
                    ),
                    transfer,
                );
                let region = vk::BufferImageCopy::default()
                    .buffer_offset(staging.offset)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(vk::Extent3D {
                        width,
                        height,
                        depth: 1,
                    });
                gpu.device.cmd_copy_buffer_to_image(
                    cmd,
                    staging.raw,
                    image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                    transfer,
                    (
                        vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                        vk::AccessFlags::SHADER_READ,
                    ),
                );
            })?;
            if let Some(old) = this.atlas.replace(image) {
                this.gpu.retire(old);
            }
            Ok(())
        })
    }

    /// 本帧没有可绘制的相机或附件时，仅提交已经准备好的上传和构建。
    pub fn skip_frame(&mut self) -> Result<FrameStatus> {
        #[cfg(feature = "overlay")]
        if let Some(overlay) = &mut self.overlay {
            overlay.discard();
        }
        if self.gpu.pending.has_work() {
            self.complete_frame()?;
            self.gpu
                .submit_commands(&mut self.previous, None, self.fence, None)?;
            self.in_flight = true;
        }
        Ok(FrameStatus::Skipped)
    }

    // 自有临时区不需要保留上一帧。换尺寸时先释放旧分配，避免两份大缓冲同时驻留。
    fn prepare_ray_bands(&mut self, extent: vk::Extent2D) -> Result<Option<u32>> {
        let Some(bands) = &self.pipeline.bands else {
            return Ok(None);
        };
        let (rows, bytes) = bands.plan(extent.width, extent.height)?;
        if self
            .shader_history
            .as_ref()
            .is_none_or(|buffer| buffer.size != bytes)
        {
            self.shader_history = None;
            self.shader_history = Some(Self::shader_workspace(
                &self.gpu,
                &self.pipeline,
                None,
                bytes,
            )?);
        }
        Ok(Some(rows))
    }

    unsafe fn trace_sequence(&self, cmd: vk::CommandBuffer, trace_extent: vk::Extent2D) {
        let gpu = &self.gpu;
        let (main, following) = if self.single_pass {
            (
                self.pipeline.single.as_ref().expect("selected at setup"),
                &[][..],
            )
        } else {
            (&self.pipeline.main, self.pipeline.following.as_slice())
        };
        main.trace(gpu, cmd, self.pipeline.main_extent.unwrap_or(trace_extent));
        if let Some(timer) = &self.stage_timer {
            timer.stamp(gpu, cmd, 8);
            if following.is_empty() {
                timer.stamp(gpu, cmd, 9);
            }
        }
        for (index, pass) in following.iter().enumerate() {
            let stage = vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR;
            let dependency = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE);
            let mut source = stage;
            if let Some((_, pipeline, group)) = self
                .pipeline
                .compute_before
                .filter(|(before, _, _)| *before == index)
            {
                let compute = vk::PipelineStageFlags::COMPUTE_SHADER;
                gpu.device.cmd_pipeline_barrier(
                    cmd,
                    stage,
                    compute,
                    vk::DependencyFlags::empty(),
                    &[dependency],
                    &[],
                    &[],
                );
                gpu.device
                    .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
                gpu.device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.pipeline.layout,
                    0,
                    &[self.pipeline.set],
                    &[],
                );
                if self.pipeline.compute_dispatches.is_empty() {
                    gpu.device.cmd_dispatch(
                        cmd,
                        trace_extent.width.div_ceil(group[0]),
                        trace_extent.height.div_ceil(group[1]),
                        1,
                    );
                } else {
                    for (step, dispatch) in self.pipeline.compute_dispatches.iter().enumerate() {
                        if step != 0 {
                            gpu.device.cmd_pipeline_barrier(
                                cmd,
                                compute,
                                compute,
                                vk::DependencyFlags::empty(),
                                &[dependency],
                                &[],
                                &[],
                            );
                        }
                        gpu.device.cmd_push_constants(
                            cmd,
                            self.pipeline.layout,
                            vk::ShaderStageFlags::COMPUTE,
                            0,
                            bytemuck::bytes_of(&dispatch.constants),
                        );
                        let [x, y, z] = dispatch.groups;
                        gpu.device.cmd_dispatch(cmd, x, y, z);
                    }
                }
                source |= compute;
            }
            if index == 0
                && let (Some(query), Some(history)) = (&self.aabb_query, &self.shader_history)
            {
                query.record(gpu, cmd, history.address());
            }
            gpu.device.cmd_pipeline_barrier(
                cmd,
                source,
                stage,
                vk::DependencyFlags::empty(),
                &[dependency],
                &[],
                &[],
            );
            if index == 0
                && let Some(timer) = &self.stage_timer
            {
                timer.stamp(gpu, cmd, 9);
            }
            let extent = self
                .pipeline
                .following_extents
                .get(index)
                .copied()
                .unwrap_or([trace_extent.width, trace_extent.height, 1]);
            pass.trace_layers(gpu, cmd, extent);
        }
    }

    unsafe fn trace_bands(
        &self,
        cmd: vk::CommandBuffer,
        extent: vk::Extent2D,
        bands: &crate::RayBands,
        band_rows: u32,
    ) {
        let gpu = &self.gpu;
        let stage = vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR;
        let dependency = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::SHADER_WRITE)
            .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE);
        for y in (0..extent.height).step_by(band_rows as usize) {
            let rows = band_rows.min(extent.height - y);
            let constants = [extent.width, extent.height, y, rows];
            gpu.device.cmd_push_constants(
                cmd,
                self.pipeline.layout,
                vk::ShaderStageFlags::RAYGEN_KHR,
                96,
                bytemuck::cast_slice(&constants),
            );
            let passes = std::iter::once((&self.pipeline.main, &[1, 1]))
                .chain(self.pipeline.following.iter().zip(&bands.scales));
            for (index, (pass, &[x_scale, y_scale])) in passes.enumerate() {
                if index != 0 || y != 0 {
                    gpu.device.cmd_pipeline_barrier(
                        cmd,
                        stage,
                        stage,
                        vk::DependencyFlags::empty(),
                        &[dependency],
                        &[],
                        &[],
                    );
                }
                pass.trace_layers(gpu, cmd, [extent.width * x_scale, rows * y_scale, 1]);
                if index == 0
                    && rows == extent.height
                    && let Some(timer) = &self.stage_timer
                {
                    timer.stamp(gpu, cmd, 8);
                    timer.stamp(gpu, cmd, 9);
                }
            }
        }
    }

    fn submit_frame(
        &mut self,
        uniforms: &[u8],
        host: Option<HostImages>,
        now: Option<std::time::Duration>,
    ) -> Result<FrameStatus> {
        if self.minimized {
            return self.skip_frame();
        }
        self.complete_frame()?;
        let trace_extent = self.trace_extent()?;
        let band_rows = self.prepare_ray_bands(trace_extent)?;
        if !self.single_pass && !self.pipeline.following.is_empty() && self.shader_history.is_none()
        {
            return Err(Error::InvalidInput(
                "multi-pass ray program requires shader history",
            ));
        }
        unsafe {
            if uniforms.len() as u64 != self.params.size {
                return Err(Error::InvalidInput("uniform block size changed"));
            }
            #[cfg(feature = "circular-bloom")]
            self.prepare_bloom()?;
            self.update_bindings(host);
            let metered = self
                .meter
                .as_mut()
                .map(|m| {
                    let linear709 = self.film.format == vk::Format::R32G32B32A32_SFLOAT;
                    m.prepare(&self.gpu, self.film.extent, linear709, now)
                })
                .transpose()?;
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
                            self.gpu
                                .window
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

            if let Some(timer) = &self.stage_timer {
                gpu.device
                    .cmd_reset_query_pool(cmd, timer.pool, 0, crate::timing::QUERY_COUNT);
            }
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

            if let Some(history) = &self.shader_history {
                let barrier = vk::BufferMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(history.raw)
                    .size(history.size);
                let stage = vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR;
                gpu.device.cmd_pipeline_barrier(
                    cmd,
                    stage,
                    stage,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[barrier],
                    &[],
                );
            }
            #[cfg(all(windows, feature = "streamline"))]
            if self.film.format == vk::Format::R16G16B16A16_SFLOAT {
                let rr = self
                    .reconstruction
                    .as_ref()
                    .ok_or(Error::InvalidInput("missing RR configuration"))?;
                rr.begin(gpu, cmd, self.film.extent)?;
            }
            // 等待上一帧光追写入和显示转换读取 HDR 后再累积。
            if self.film.format != vk::Format::R16G16B16A16_SFLOAT {
                image_barrier(
                    gpu,
                    cmd,
                    self.film.color.raw,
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
            }
            gpu.device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::RAY_TRACING_KHR,
                self.pipeline.layout,
                0,
                &[self.pipeline.set],
                &[],
            );
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 0);
            }
            #[cfg(all(windows, feature = "streamline"))]
            if self.reconstruction.is_some() {
                if let Some(guides) = &self.pipeline.guides {
                    guides.trace(gpu, cmd, trace_extent);
                }
            }
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 1);
                timer.stamp(gpu, cmd, 2);
            }
            if self.pre_trace_enabled {
                if let Some(pass) = &self.pipeline.pre_trace {
                    let stage = vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR;
                    let dependency = vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                        .dst_access_mask(
                            vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                        );
                    gpu.device.cmd_pipeline_barrier(
                        cmd,
                        stage,
                        stage,
                        vk::DependencyFlags::empty(),
                        &[dependency],
                        &[],
                        &[],
                    );
                    pass.trace(gpu, cmd, trace_extent);
                    gpu.device.cmd_pipeline_barrier(
                        cmd,
                        stage,
                        stage,
                        vk::DependencyFlags::empty(),
                        &[dependency],
                        &[],
                        &[],
                    );
                }
            }
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 3);
                timer.stamp(gpu, cmd, 4);
            }
            if let (Some(bands), Some(rows)) = (&self.pipeline.bands, band_rows) {
                self.trace_bands(cmd, trace_extent, bands, rows);
                // 多带时各阶段交错，计时器将整段计入主路径。
                if rows < trace_extent.height
                    && let Some(timer) = &self.stage_timer
                {
                    timer.stamp(gpu, cmd, 8);
                    timer.stamp(gpu, cmd, 9);
                }
            } else {
                self.trace_sequence(cmd, trace_extent);
            }
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 5);
                timer.stamp(gpu, cmd, 6);
            }
            #[cfg(all(windows, feature = "streamline"))]
            if let Some(rr) = self.reconstruction.as_mut() {
                rr.record(gpu, cmd, &self.film.color)?;
            }
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 7);
            }

            if let Some(push) = metered {
                self.record_display(
                    cmd,
                    self.film
                        .composite
                        .as_ref()
                        .or(self.film.display.as_ref())
                        .expect("metered display"),
                    Some(&push),
                );
            }
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 10);
            }
            #[cfg(feature = "overlay")]
            if let Some(overlay) = &mut self.overlay {
                overlay.record(
                    cmd,
                    self.film.extent,
                    self.film.composite.as_ref().expect("linear UI").raw,
                )?;
            }
            if let Some(timer) = &self.stage_timer {
                timer.stamp(gpu, cmd, 11);
            }
            if let Some(linear) = &self.film.composite {
                use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
                for (image, access) in [
                    (linear, A::SHADER_READ),
                    (self.film.display.as_ref().unwrap(), A::SHADER_WRITE),
                ] {
                    image_barrier(
                        gpu,
                        cmd,
                        image.raw,
                        L::GENERAL,
                        L::GENERAL,
                        (S::ALL_COMMANDS, A::MEMORY_READ | A::MEMORY_WRITE),
                        (S::COMPUTE_SHADER, access),
                    );
                }
                gpu.device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.pipeline.layout,
                    0,
                    &[self.pipeline.encode_set],
                    &[],
                );
                gpu.device.cmd_bind_pipeline(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.pipeline.encode,
                );
                gpu.device.cmd_dispatch(
                    cmd,
                    self.film.extent.width.div_ceil(8),
                    self.film.extent.height.div_ceil(8),
                    1,
                );
            }
            if let Some((swapchain, index)) = image_index {
                let display = self.output_image(cmd);
                image_barrier(
                    gpu,
                    cmd,
                    display.raw,
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    (
                        vk::PipelineStageFlags::COMPUTE_SHADER
                            | vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR
                            | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                        vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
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
                        vk::PipelineStageFlags::COMPUTE_SHADER
                            | vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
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
                let display = self.output_image(cmd);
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
            self.gpu.stage(&self.params, uniforms)?;
            self.gpu.submit_commands(
                &mut self.previous,
                Some(cmd),
                self.fence,
                image_index.map(|(swapchain, index)| (self.acquired, swapchain.finished[index])),
            )?;
            #[cfg(feature = "overlay")]
            if let Some(overlay) = &mut self.overlay {
                overlay.submitted();
            }
            self.in_flight = true;
            if let Some(timer) = &mut self.stage_timer {
                timer.submitted = true;
            }
            #[cfg(all(windows, feature = "streamline"))]
            if let Some(rr) = &mut self.reconstruction {
                rr.submitted();
            }
            if let Some(meter) = &mut self.meter {
                meter.timeline.submitted();
            }
            if let Some(evidence) = &mut self.pipeline.evidence {
                evidence.frame([self.film.extent.width, self.film.extent.height], uniforms)?;
            }
            if let Some((swapchain, index)) = image_index {
                self.gpu
                    .window
                    .as_ref()
                    .ok_or(Error::MissingWindow)?
                    .pre_present_notify();
                let swaps = [swapchain.raw];
                let indices = [index as u32];
                match self.gpu.swapchain_api.queue_present(
                    self.gpu.queue,
                    &vk::PresentInfoKHR::default()
                        .wait_semaphores(&[swapchain.finished[index]])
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
                    self.gpu
                        .window
                        .as_ref()
                        .ok_or(Error::MissingWindow)?
                        .inner_size(),
                )?;
                return Ok(FrameStatus::TargetsRecreated);
            }
        }
        Ok(FrameStatus::Submitted)
    }

    unsafe fn output_image(&self, cmd: vk::CommandBuffer) -> &Image {
        if let Some(display) = &self.film.display {
            if self.meter.is_none() {
                self.record_display(cmd, display, None);
            }
            display
        } else {
            &self.film.color
        }
    }

    unsafe fn record_display(
        &self,
        cmd: vk::CommandBuffer,
        display: &Image,
        push: Option<&crate::metering::Push>,
    ) {
        let gpu = &self.gpu;
        let compute = vk::PipelineStageFlags::COMPUTE_SHADER;
        image_barrier(
            gpu,
            cmd,
            self.film.color.raw,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
            (
                if self.film.format == vk::Format::R16G16B16A16_SFLOAT {
                    vk::PipelineStageFlags::ALL_COMMANDS
                } else {
                    vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR
                },
                vk::AccessFlags::MEMORY_WRITE,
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
        #[cfg(feature = "circular-bloom")]
        if self.bloom_enabled {
            self.bloom.as_ref().expect("enabled bloom").record(cmd);
        }
        #[cfg(not(feature = "circular-bloom"))]
        let set = self.pipeline.set;
        #[cfg(feature = "circular-bloom")]
        let set = self.pipeline.display_set;
        gpu.device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            self.pipeline.layout,
            0,
            &[set],
            &[],
        );
        if let Some(push) = push {
            self.pipeline.meter.as_ref().expect("meter program").record(
                cmd,
                self.pipeline.layout,
                push,
            );
        }
        gpu.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline.display);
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

    fn read_image(&mut self, display: bool, bytes_per_pixel: u64) -> Result<Vec<u8>> {
        self.complete_frame()?;
        #[cfg(feature = "circular-bloom")]
        self.prepare_bloom()?;
        self.update_bindings(None);
        let gpu = &self.gpu;
        let image = if display {
            self.film
                .display
                .as_ref()
                .ok_or(Error::InvalidInput("display output was not requested"))?
        } else {
            &self.film.color
        };
        let readback = Buffer::new(
            gpu,
            self.film.extent.width as u64 * self.film.extent.height as u64 * bytes_per_pixel,
            vk::BufferUsageFlags::TRANSFER_DST,
            true,
        )?;
        let cmd = self.command;
        unsafe {
            gpu.device
                .reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            gpu.device.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            if display && self.swapchain.is_none() && self.meter.is_none() {
                self.record_display(cmd, image, None);
            }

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
            gpu.device.end_command_buffer(cmd)?;
        }
        self.gpu
            .submit_commands(&mut self.previous, Some(cmd), self.fence, None)?;
        self.in_flight = true;
        // 读回缓冲在等待失败时也要保活，直到设备结束本次提交。
        if let Err(e) = self.complete_frame() {
            self.gpu.retire(readback);
            return Err(e);
        }
        readback.read()
    }

    /// 通用光追阶段的像素范围。重建启用后使用实际输入尺寸，尚未配置输入时返回错误。
    pub fn trace_extent(&self) -> Result<vk::Extent2D> {
        #[cfg(all(windows, feature = "streamline"))]
        if let Some(rr) = &self.reconstruction {
            return rr.input();
        }
        Ok(self.film.extent)
    }

    /// 返回当前累积图像的像素宽高。
    pub fn extent(&self) -> (usize, usize) {
        (
            self.film.extent.width as usize,
            self.film.extent.height as usize,
        )
    }

    /// 按 RGBA32F 格式读回线性 BT.709 HDR 图像，保留色域外的负分量。
    pub fn read_hdr(&mut self) -> Result<Vec<u8>> {
        if self.film.format == vk::Format::R16G16B16A16_SFLOAT {
            let packed = self.read_image(false, 8)?;
            let mut rgba = Vec::with_capacity(packed.len() * 2);
            for row in packed
                .chunks_exact(self.film.extent.width as usize * 8)
                .rev()
            {
                for pixel in row.as_chunks::<8>().0 {
                    let wide = pixel.as_chunks::<2>().0;
                    let value = rr_to_bt709(std::array::from_fn(|i| {
                        half::f16::from_le_bytes(wide[i]).to_f32()
                    }));
                    for channel in value {
                        rgba.extend_from_slice(&channel.to_le_bytes());
                    }
                }
            }
            return Ok(rgba);
        }
        if self.film.format != vk::Format::R32G32B32A32_SFLOAT {
            return Err(Error::InvalidInput("film is not HDR"));
        }
        self.read_image(false, 16)
    }

    /// 按 RGBA8 格式读回显示转换后的图像。
    pub fn read_display(&mut self) -> Result<Vec<u8>> {
        self.read_image(self.film.format != vk::Format::R8G8B8A8_UNORM, 4)
    }
}

#[cfg(feature = "overlay")]
impl RayDispatch {
    /// 离屏与示例用的整屏方形树。返回 None 表示本帧必须从原输入重建，不能提交部分结果。
    #[cfg(feature = "display-tests")]
    pub fn try_square_tree(&mut self, tree: &crate::SquareTree) -> Result<Option<u32>> {
        let e = self.film.extent;
        if self.meter.is_none() || !self.gpu.owns_device() || e.width == 0 || e.height == 0 {
            return Err(Error::InvalidInput(
                "square tree requires an owned metered display",
            ));
        }
        let limit = self.overlay.as_ref().map_or_else(
            || crate::overlay::Overlay::buffer_limit(&self.gpu),
            |o| o.limit(),
        );
        let Some(plan) = tree.plan([e.width, e.height], limit) else {
            return Ok(None);
        };
        self.complete_frame()?;
        if self.overlay.is_none() {
            self.overlay = Some(crate::overlay::Overlay::new(&self.gpu)?);
        }
        self.overlay
            .as_mut()
            .unwrap()
            .try_tree(&self.gpu, plan, tree)
    }

    /// 复制本帧二维实例；在上一帧完成后复用映射区。仅支持自有设备的测光显示目标。
    pub fn set_overlay(&mut self, frame: &render2d_gpu::Frame2d) -> Result<()> {
        self.set_overlay_with_options(frame, render2d_gpu::Options::RECOMMENDED)
    }

    /// 指定二维规划选项。选项变化时规划器使旧设备快照失效。
    pub fn set_overlay_with_options(
        &mut self,
        frame: &render2d_gpu::Frame2d,
        options: render2d_gpu::Options,
    ) -> Result<()> {
        let e = self.film.extent;
        if self.meter.is_none()
            || !self.gpu.owns_device()
            || frame.extent() != [e.width, e.height]
            || frame.extent().contains(&0)
        {
            return Err(Error::InvalidInput(
                "overlay requires matching owned metered display",
            ));
        }
        self.complete_frame()?;
        if self.overlay.is_none() {
            self.overlay = Some(crate::overlay::Overlay::new(&self.gpu)?);
        }
        let overlay = self.overlay.as_mut().unwrap();
        overlay.options = options;
        overlay.update(&self.gpu, frame)
    }
}

impl Drop for RayDispatch {
    fn drop(&mut self) {
        unsafe {
            let _ = self.gpu.device.device_wait_idle();
            self.previous.recycle(&self.gpu);
            {
                let mut batch = std::mem::take(&mut self.gpu.pending);
                batch.recycle(&self.gpu);
            }
            if let Some(timer) = self.stage_timer.take() {
                self.gpu.device.destroy_query_pool(timer.pool, None);
            }
            self.gpu.device.destroy_fence(self.fence, None);
            self.gpu.device.destroy_semaphore(self.acquired, None);
            if self.command != vk::CommandBuffer::null() {
                self.gpu
                    .device
                    .free_command_buffers(self.gpu.pool, &[self.command]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RayGeometry, rr_to_bt709};

    #[test]
    fn rr_readback_inverts_the_working_gamut_before_display_clipping() {
        let green = rr_to_bt709([0.32928303, 0.9195404, 0.08801331, 0.75]);
        for (actual, target) in green.into_iter().zip([0., 1., 0., 0.75]) {
            assert!((actual - target).abs() < 2e-6);
        }
        let [r, g, b, a] = rr_to_bt709([0., 2., 0., 1.]);
        assert!(r < -1. && g > 2. && b < 0. && a == 1.);
    }

    #[test]
    fn geometry_ids_increase_and_never_wrap() {
        let mut last = RayGeometry(0);
        assert_eq!(last.issue().unwrap(), RayGeometry(1));
        assert_eq!(last.issue().unwrap(), RayGeometry(2));
        last = RayGeometry(u64::MAX);
        assert!(last.issue().is_err());
        assert_eq!(last, RayGeometry(u64::MAX));
    }
}
