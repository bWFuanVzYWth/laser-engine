//! 独立程序由 wgpu 持有 instance/surface，ash 创建设备。宿主模式只借用 Vulkan 句柄，释放时归还设备。
//! 不混用 wgpu 的提交/状态跟踪，因此无需在两个 API 间猜测资源状态。
#![allow(unsafe_op_in_unsafe_fn)]

use crate::Result;
use crate::error::Error;
use ash::{khr, vk, vk::Handle};
#[cfg(feature = "standalone")]
use std::ffi::CStr;
use std::sync::mpsc;
use winit::window::Window;

#[cfg(feature = "standalone")]
unsafe extern "system" fn debug_callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _kind: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user: *mut std::ffi::c_void,
) -> vk::Bool32 {
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        // SAFETY: messenger 独占持有发送端的固定堆地址，注销回调后才释放。
        let events = unsafe { &*user.cast::<mpsc::Sender<()>>() };
        // NGX 在清理自身的私有工作图时触发已知同步诊断。仍输出完整消息。
        #[cfg(feature = "streamline")]
        let ngx_clear = !data.is_null() && !(*data).p_message.is_null() && {
            let msg = CStr::from_ptr((*data).p_message).to_string_lossy();
            streamline::is_ngx_clear_sync_diagnostic(&msg)
        };
        #[cfg(not(feature = "streamline"))]
        let ngx_clear = false;
        if !ngx_clear {
            let _ = events.send(());
        }
    }
    if !data.is_null() && !(*data).p_message.is_null() {
        eprintln!(
            "[Vulkan {severity:?}] {}",
            CStr::from_ptr((*data).p_message).to_string_lossy()
        );
    }
    vk::FALSE
}

struct DebugMessenger {
    api: ash::ext::debug_utils::Instance,
    handle: vk::DebugUtilsMessengerEXT,
    _events: Box<mpsc::Sender<()>>,
}

pub struct Gpu {
    pub(crate) pending: crate::submission::Submission,
    // 这些 owner 最后自动析构。绝不手动 destroy wgpu 借出的 instance/surface。
    #[cfg(feature = "standalone")]
    _surface_owner: Option<wgpu::Surface<'static>>,
    pub(crate) window: Option<Window>,
    #[cfg(feature = "standalone")]
    _instance_owner: Option<wgpu::Instance>,
    _loader: Option<ash::Entry>,
    pub instance: ash::Instance,
    pub device: ash::Device,
    pub physical: vk::PhysicalDevice,
    pub surface: vk::SurfaceKHR,
    pub surface_api: khr::surface::Instance,
    pub swapchain_api: khr::swapchain::Device,
    pub rt: khr::ray_tracing_pipeline::Device,
    pub accel: khr::acceleration_structure::Device,
    pub queue: vk::Queue,
    pub(crate) queue_family: u32,
    #[cfg(all(windows, feature = "streamline"))]
    pub(crate) rr_capable: bool,
    pub(crate) executable_statistics: bool,

    pub pool: vk::CommandPool,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    pub rt_properties: vk::PhysicalDeviceRayTracingPipelinePropertiesKHR<'static>,
    pub scratch_alignment: u64,
    pub ray_query: bool,
    pub micromap_limits: Option<[u32; 2]>,
    #[cfg(feature = "standalone")]
    pub shader_reorder: bool,
    debug: Option<DebugMessenger>,
    pub(crate) validation_events: Option<mpsc::Receiver<()>>,
}

impl Gpu {
    #[cfg(any(feature = "overlay", all(windows, feature = "streamline")))]
    pub(crate) fn owns_device(&self) -> bool {
        self._loader.is_none()
    }

    /// 选择支持光线追踪的设备，可按窗口启用呈现并按需启用验证层。
    #[cfg(feature = "standalone")]
    pub fn new(
        window: Option<Window>,
        validate: bool,
        shader_debug_info: bool,
        requested: crate::RayFeatures,
    ) -> Result<Self> {
        Self::new_with_ray_query(window, validate, shader_debug_info, requested, false)
    }

    /// 当调用方声明内联 AABB 查询时，要求 VK_KHR_ray_query。
    #[cfg(feature = "standalone")]
    pub(crate) fn new_with_ray_query(
        window: Option<Window>,
        validate: bool,
        shader_debug_info: bool,
        requested: crate::RayFeatures,
        require_ray_query: bool,
    ) -> Result<Self> {
        // SAFETY: 所有借出的 ash 句柄都由下面保留的 wgpu owner 维持生命期。
        unsafe {
            let owner = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN,
                flags: if validate {
                    wgpu::InstanceFlags::VALIDATION | wgpu::InstanceFlags::DEBUG
                } else {
                    wgpu::InstanceFlags::empty()
                },
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let hal = owner
                .as_hal::<wgpu::hal::api::Vulkan>()
                .ok_or(Error::NoHal)?;
            let shared = hal.shared_instance();
            if validate
                && !shared
                    .entry()
                    .enumerate_instance_layer_properties()?
                    .iter()
                    .any(|p| {
                        CStr::from_ptr(p.layer_name.as_ptr()) == c"VK_LAYER_KHRONOS_validation"
                    })
            {
                return Err(Error::NoLayer);
            }
            let instance = shared.raw_instance().clone();
            let surface_api = khr::surface::Instance::new(shared.entry(), &instance);
            // SAFETY: Gpu 独占窗口；surface 先于 window 析构，且不向外转移。
            let surface_owner = window
                .as_ref()
                .map(|w| -> crate::Result<_> {
                    let target = wgpu::SurfaceTargetUnsafe::from_display_and_window(w, w)
                        .map_err(|_| Error::InvalidInput("missing window handle"))?;
                    Ok(owner.create_surface_unsafe(target)?)
                })
                .transpose()?;
            let surface = if let Some(s) = &surface_owner {
                s.as_hal::<wgpu::hal::api::Vulkan>()
                    .and_then(|s| s.raw_native_handle())
                    .ok_or(Error::NoSurface)?
            } else {
                vk::SurfaceKHR::null()
            };

            let base_extensions = [
                khr::acceleration_structure::NAME,
                khr::ray_tracing_pipeline::NAME,
                khr::deferred_host_operations::NAME,
            ];
            let mut queue_flags = vk::QueueFlags::COMPUTE;
            if surface_owner.is_some() || cfg!(feature = "overlay") {
                // 窗口 blit 和离屏二维 绘制都需要图形队列。
                queue_flags |= vk::QueueFlags::GRAPHICS;
            }
            let mut selected = None;
            for physical in instance.enumerate_physical_devices()? {
                let properties = instance.get_physical_device_properties(physical);
                if properties.api_version < vk::API_VERSION_1_2 {
                    continue;
                }
                let mut extensions = base_extensions.to_vec();
                // Vulkan 1.3 将 Slang 调试信息所需的非语义指令扩展纳入核心。
                if surface != vk::SurfaceKHR::null() {
                    extensions.push(khr::swapchain::NAME);
                }
                if shader_debug_info && properties.api_version < vk::API_VERSION_1_3 {
                    extensions.push(khr::shader_non_semantic_info::NAME);
                }
                if require_ray_query {
                    extensions.push(khr::ray_query::NAME);
                }
                let available = instance.enumerate_device_extension_properties(physical)?;
                #[cfg(feature = "streamline")]
                let rr = if properties.api_version >= vk::API_VERSION_1_3
                    && streamline::DEVICE_EXTENSIONS.iter().all(|name| {
                        available
                            .iter()
                            .any(|e| CStr::from_ptr(e.extension_name.as_ptr()) == *name)
                    }) {
                    let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
                    let mut v13 = vk::PhysicalDeviceVulkan13Features::default();
                    let mut query = vk::PhysicalDeviceFeatures2::default()
                        .push_next(&mut v12)
                        .push_next(&mut v13);
                    instance.get_physical_device_features2(physical, &mut query);
                    let core = query.features;
                    v12.timeline_semaphore != 0
                        && v12.descriptor_indexing != 0
                        && v13.private_data != 0
                        && v13.synchronization2 != 0
                        && core.shader_storage_image_extended_formats != 0
                        && core.shader_storage_image_write_without_format != 0
                        && instance
                            .get_physical_device_queue_family_properties(physical)
                            .iter()
                            .any(|q| {
                                q.queue_flags
                                    .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
                            })
                } else {
                    false
                };
                #[cfg(feature = "streamline")]
                if rr {
                    extensions.extend(streamline::DEVICE_EXTENSIONS);
                }
                #[cfg(not(feature = "streamline"))]
                let rr = false;
                if !extensions.iter().all(|required| {
                    available
                        .iter()
                        .any(|e| CStr::from_ptr(e.extension_name.as_ptr()) == *required)
                }) {
                    continue;
                }
                // 仅证据模式请求编译统计；游戏借用设备与普通渲染不启用该扩展。
                if std::env::var_os("LASER_SHADER_EVIDENCE_DIR").is_some()
                    && available.iter().any(|e| {
                        CStr::from_ptr(e.extension_name.as_ptr())
                            == khr::pipeline_executable_properties::NAME
                    })
                {
                    let mut stats =
                        vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
                    instance.get_physical_device_features2(
                        physical,
                        &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut stats),
                    );
                    if stats.pipeline_executable_info != 0 {
                        extensions.push(khr::pipeline_executable_properties::NAME);
                    }
                }
                let mut bda = vk::PhysicalDeviceBufferDeviceAddressFeatures::default();
                let mut accel = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default();
                let mut rt = vk::PhysicalDeviceRayTracingPipelineFeaturesKHR::default();
                let mut features = vk::PhysicalDeviceFeatures2::default()
                    .push_next(&mut bda)
                    .push_next(&mut accel)
                    .push_next(&mut rt);
                instance.get_physical_device_features2(physical, &mut features);
                if bda.buffer_device_address == 0
                    || accel.acceleration_structure == 0
                    || rt.ray_tracing_pipeline == 0
                {
                    continue;
                }
                if require_ray_query {
                    let mut ray_query = vk::PhysicalDeviceRayQueryFeaturesKHR::default();
                    instance.get_physical_device_features2(
                        physical,
                        &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut ray_query),
                    );
                    if ray_query.ray_query == 0 {
                        continue;
                    }
                }
                if requested.shader_reorder
                    && available
                        .iter()
                        .any(|e| CStr::from_ptr(e.extension_name.as_ptr()) == crate::reorder::NAME)
                    && crate::reorder::recommended(&instance, physical)
                {
                    extensions.push(crate::reorder::NAME);
                }
                if requested.opacity_micromap {
                    let has = |name: &CStr| {
                        available
                            .iter()
                            .any(|e| CStr::from_ptr(e.extension_name.as_ptr()) == name)
                    };
                    let core_sync = properties.api_version >= vk::API_VERSION_1_3;
                    if has(ash::ext::opacity_micromap::NAME)
                        && (core_sync || has(khr::synchronization2::NAME))
                    {
                        let mut omm = vk::PhysicalDeviceOpacityMicromapFeaturesEXT::default();
                        instance.get_physical_device_features2(
                            physical,
                            &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut omm),
                        );
                        if omm.micromap != 0 {
                            extensions.push(ash::ext::opacity_micromap::NAME);
                            if !core_sync {
                                extensions.push(khr::synchronization2::NAME);
                            }
                        }
                    }
                }
                for (family, q) in instance
                    .get_physical_device_queue_family_properties(physical)
                    .iter()
                    .enumerate()
                {
                    if !q.queue_flags.contains(queue_flags)
                        || rr && !q.queue_flags.contains(vk::QueueFlags::GRAPHICS)
                    {
                        continue;
                    }
                    if surface != vk::SurfaceKHR::null()
                        && !surface_api.get_physical_device_surface_support(
                            physical,
                            family as u32,
                            surface,
                        )?
                    {
                        continue;
                    }
                    let rank = if properties.device_type == vk::PhysicalDeviceType::DISCRETE_GPU {
                        2
                    } else {
                        1
                    };
                    if selected
                        .as_ref()
                        .is_none_or(|&(_, _, old_rank, _)| rank > old_rank)
                    {
                        selected = Some((physical, family as u32, rank, extensions));
                    }
                    break;
                }
            }
            let (physical, family, _, extensions) = selected.ok_or(Error::NoDevice)?;
            let properties = instance.get_physical_device_properties(physical);
            println!(
                "GPU: {}",
                CStr::from_ptr(properties.device_name.as_ptr()).to_string_lossy()
            );

            let mut bda = vk::PhysicalDeviceBufferDeviceAddressFeatures::default()
                .buffer_device_address(true);
            let mut accel_features = vk::PhysicalDeviceAccelerationStructureFeaturesKHR::default()
                .acceleration_structure(true);
            let mut rt_features = vk::PhysicalDeviceRayTracingPipelineFeaturesKHR::default()
                .ray_tracing_pipeline(true);
            let priorities = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let extension_ptrs: Vec<_> = extensions.iter().map(|e| e.as_ptr()).collect();
            let mut info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&extension_ptrs)
                .push_next(&mut accel_features)
                .push_next(&mut rt_features);
            let mut ray_query = vk::PhysicalDeviceRayQueryFeaturesKHR::default().ray_query(true);
            if require_ray_query {
                info = info.push_next(&mut ray_query);
            }
            let rr_capable = extensions.contains(&c"VK_NVX_binary_import");
            let mut v12 = vk::PhysicalDeviceVulkan12Features::default()
                .timeline_semaphore(true)
                .descriptor_indexing(true)
                .buffer_device_address(true);
            let mut v13 = vk::PhysicalDeviceVulkan13Features::default()
                .private_data(true)
                .synchronization2(true);
            let core = vk::PhysicalDeviceFeatures::default()
                .shader_storage_image_extended_formats(true)
                .shader_storage_image_write_without_format(true);
            info = if rr_capable {
                info.push_next(&mut v12)
                    .push_next(&mut v13)
                    .enabled_features(&core)
            } else {
                info.push_next(&mut bda)
            };
            let enable_micromap = extensions.contains(&ash::ext::opacity_micromap::NAME);
            let mut omm = vk::PhysicalDeviceOpacityMicromapFeaturesEXT::default().micromap(true);
            if enable_micromap {
                info = info.push_next(&mut omm);
            }
            let shader_reorder = extensions.contains(&crate::reorder::NAME);
            let mut reorder = crate::reorder::Features::new(true);
            if shader_reorder {
                info = info.push_next(&mut reorder);
            }
            let executable_statistics =
                extensions.contains(&khr::pipeline_executable_properties::NAME);
            let mut stats = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default()
                .pipeline_executable_info(true);
            if executable_statistics {
                info = info.push_next(&mut stats);
            }
            let debug_api = if validate {
                if !shared.extensions().contains(&ash::ext::debug_utils::NAME) {
                    return Err(Error::NoDebugUtils);
                }
                Some(ash::ext::debug_utils::Instance::new(
                    shared.entry(),
                    &instance,
                ))
            } else {
                None
            };
            // 自己创建 logical device，明确启用 RT pipeline，而非假定 wgpu device 已启用它。
            let device = instance.create_device(physical, &info, None)?;
            let queue = device.get_device_queue(family, 0);
            let mut rt_properties = vk::PhysicalDeviceRayTracingPipelinePropertiesKHR::default();
            let mut as_properties = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
            let mut props = vk::PhysicalDeviceProperties2::default()
                .push_next(&mut rt_properties)
                .push_next(&mut as_properties);
            instance.get_physical_device_properties2(physical, &mut props);
            rt_properties.p_next = std::ptr::null_mut();
            let memory = instance.get_physical_device_memory_properties(physical);
            let mut gpu = Self {
                queue_family: family,
                #[cfg(all(windows, feature = "streamline"))]
                rr_capable,
                executable_statistics,
                pending: Default::default(),
                rt: khr::ray_tracing_pipeline::Device::new(&instance, &device),
                accel: khr::acceleration_structure::Device::new(&instance, &device),
                swapchain_api: khr::swapchain::Device::new(&instance, &device),
                shader_reorder,
                ray_query: require_ray_query,
                micromap_limits: enable_micromap.then(|| Self::opacity_limits(&instance, physical)),
                _surface_owner: surface_owner,
                window,
                _instance_owner: Some(owner),
                _loader: None,
                instance,
                device,
                physical,
                surface,
                surface_api,
                queue,

                pool: vk::CommandPool::null(),
                memory,
                rt_properties,
                scratch_alignment: as_properties.min_acceleration_structure_scratch_offset_alignment
                    as u64,
                debug: None,
                validation_events: None,
            };
            // 先让设备归 Gpu 所有，后续创建失败时由同一条析构路径回收。
            gpu.pool = gpu.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?;
            if let Some(api) = debug_api {
                let (events, receiver) = mpsc::channel::<()>();
                let events = Box::new(events);
                let messenger = api.create_debug_utils_messenger(
                    &vk::DebugUtilsMessengerCreateInfoEXT::default()
                        .message_severity(
                            vk::DebugUtilsMessageSeverityFlagsEXT::WARNING
                                | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR,
                        )
                        .message_type(
                            vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                                | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                                | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
                        )
                        .user_data(std::ptr::from_ref(&*events).cast_mut().cast())
                        .pfn_user_callback(Some(debug_callback)),
                    None,
                )?;
                gpu.debug = Some(DebugMessenger {
                    api,
                    handle: messenger,
                    _events: events,
                });
                gpu.validation_events = Some(receiver);
            }
            Ok(gpu)
        }
    }

    fn opacity_limits(instance: &ash::Instance, physical: vk::PhysicalDevice) -> [u32; 2] {
        let mut limits = vk::PhysicalDeviceOpacityMicromapPropertiesEXT::default();
        unsafe {
            instance.get_physical_device_properties2(
                physical,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut limits),
            );
        }
        [
            limits.max_opacity2_state_subdivision_level,
            limits.max_opacity4_state_subdivision_level,
        ]
    }

    pub(crate) unsafe fn borrow(host: crate::BorrowedDevice) -> Result<Self> {
        let entry = ash::Entry::load().map_err(|_| Error::InvalidInput("missing Vulkan loader"))?;
        let instance =
            ash::Instance::load(entry.static_fn(), vk::Instance::from_raw(host.instance));
        let device = ash::Device::load(instance.fp_v1_0(), vk::Device::from_raw(host.device));
        let physical = vk::PhysicalDevice::from_raw(host.physical);
        let mut rt_properties = vk::PhysicalDeviceRayTracingPipelinePropertiesKHR::default();
        let mut accel = vk::PhysicalDeviceAccelerationStructurePropertiesKHR::default();
        instance.get_physical_device_properties2(
            physical,
            &mut vk::PhysicalDeviceProperties2::default()
                .push_next(&mut rt_properties)
                .push_next(&mut accel),
        );
        rt_properties.p_next = std::ptr::null_mut();
        let pool = device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(host.family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        Ok(Self {
            pending: Default::default(),
            rt: khr::ray_tracing_pipeline::Device::new(&instance, &device),
            accel: khr::acceleration_structure::Device::new(&instance, &device),
            swapchain_api: khr::swapchain::Device::new(&instance, &device),
            surface_api: khr::surface::Instance::new(&entry, &instance),
            memory: instance.get_physical_device_memory_properties(physical),
            #[cfg(feature = "standalone")]
            shader_reorder: host.shader_reorder,
            ray_query: host.ray_query,
            micromap_limits: host
                .opacity_micromap
                .then(|| Self::opacity_limits(&instance, physical)),
            physical,
            instance,
            device,
            _loader: Some(entry),
            queue_family: host.family,
            #[cfg(all(windows, feature = "streamline"))]
            rr_capable: false,
            executable_statistics: false,
            #[cfg(feature = "standalone")]
            _instance_owner: None,
            #[cfg(feature = "standalone")]
            _surface_owner: None,
            window: None,
            queue: vk::Queue::from_raw(host.queue),
            pool,
            surface: vk::SurfaceKHR::null(),
            debug: None,
            validation_events: None,
            rt_properties,
            scratch_alignment: accel.min_acceleration_structure_scratch_offset_alignment as u64,
        })
    }

    /// 从允许的内存类型中选择满足全部属性要求的一项。
    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Result<u32> {
        (0..self.memory.memory_type_count)
            .find(|&i| {
                bits & (1 << i) != 0
                    && self.memory.memory_types[i as usize]
                        .property_flags
                        .contains(flags)
            })
            .ok_or_else(|| Error::MemoryType(flags))
    }

    /// 从设备命令池分配主命令缓冲区。
    pub fn commands(&self) -> Result<vk::CommandBuffer> {
        unsafe {
            Ok(self.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0])
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            {
                let mut pending = std::mem::take(&mut self.pending);
                pending.recycle(self);
            }
            self.device.destroy_command_pool(self.pool, None);
            if self._loader.is_none() {
                self.device.destroy_device(None);
            }
            if let Some(debug) = &self.debug {
                debug.api.destroy_debug_utils_messenger(debug.handle, None);
            }
        }
    }
}

pub struct Buffer {
    device: ash::Device,
    pub(crate) usage: vk::BufferUsageFlags,
    pub(crate) capacity: u64,
    pub raw: vk::Buffer,
    pub memory: vk::DeviceMemory,
    pub size: u64,
}

impl laser_gpu::Storage for Buffer {
    fn byte_len(&self) -> u64 {
        self.size
    }
}

impl Buffer {
    /// 创建设备本地缓冲区，或 CPU 直接访问的临时缓冲区。
    pub fn new(gpu: &Gpu, size: u64, usage: vk::BufferUsageFlags, host: bool) -> Result<Self> {
        let required = if host {
            Self::mapped_flags()
        } else {
            vk::MemoryPropertyFlags::DEVICE_LOCAL
        };
        Self::with_memory(gpu, size, usage, required)
    }

    /// 供覆盖层直接写入显存。设备缺少兼容内存时由调用方选择回退。
    #[cfg(feature = "overlay")]
    pub(crate) fn mapped_local(gpu: &Gpu, size: u64, usage: vk::BufferUsageFlags) -> Result<Self> {
        Self::with_memory(
            gpu,
            size,
            usage,
            Self::mapped_flags() | vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
    }

    fn with_memory(
        gpu: &Gpu,
        size: u64,
        usage: vk::BufferUsageFlags,
        required: vk::MemoryPropertyFlags,
    ) -> Result<Self> {
        unsafe {
            let raw = gpu.device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?;
            let mut buffer = Self {
                usage,
                capacity: size,
                device: gpu.device.clone(),
                raw,
                memory: vk::DeviceMemory::null(),
                size,
            };
            let req = gpu.device.get_buffer_memory_requirements(raw);
            let memory_type = gpu.memory_type(req.memory_type_bits, required)?;
            let mut allocation_flags = vk::MemoryAllocateFlagsInfo::default()
                .flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
            let mut info = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(memory_type);
            if usage.contains(vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS) {
                info = info.push_next(&mut allocation_flags);
            }
            buffer.memory = gpu.device.allocate_memory(&info, None)?;
            gpu.device.bind_buffer_memory(raw, buffer.memory, 0)?;
            Ok(buffer)
        }
    }

    fn mapped_flags() -> vk::MemoryPropertyFlags {
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
    }

    /// GPU 长期使用的缓冲只需设备本地内存，上传通过帧暂存页复制。
    pub(crate) fn resident(gpu: &Gpu, size: u64, usage: vk::BufferUsageFlags) -> Result<Self> {
        Self::new(gpu, size, usage | vk::BufferUsageFlags::TRANSFER_DST, false)
    }

    /// 创建设备本地缓冲区，把初始化复制加入当前帧的上传阶段。
    pub fn upload(gpu: &mut Gpu, data: &[u8], usage: vk::BufferUsageFlags) -> Result<Self> {
        let buffer = Self::resident(gpu, data.len() as u64, usage)?;
        gpu.stage(&buffer, data)?;
        Ok(buffer)
    }

    /// 持续映射新建的 HOST_COHERENT 上传页。调用者独占写入并按 fence 控制重用；
    /// vkFreeMemory 在页析构时同时解除映射。
    pub(crate) fn map_upload(&self) -> Result<std::ptr::NonNull<u8>> {
        let ptr = unsafe {
            self.device
                .map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty())?
        };
        std::ptr::NonNull::new(ptr.cast()).ok_or(crate::Error::InvalidInput("null upload mapping"))
    }

    /// 将整个主机可见缓冲区复制到 CPU 内存。
    pub fn read(&self) -> Result<Vec<u8>> {
        unsafe {
            let src =
                self.device
                    .map_memory(self.memory, 0, self.size, vk::MemoryMapFlags::empty())?;
            let bytes = std::slice::from_raw_parts(src.cast::<u8>(), self.size as usize).to_vec();
            self.device.unmap_memory(self.memory);
            Ok(bytes)
        }
    }

    #[cfg(feature = "overlay")]
    pub(crate) fn belongs_to(&self, gpu: &Gpu) -> bool {
        self.device.handle() == gpu.device.handle()
    }

    /// 取得供着色器或加速结构使用的设备地址。
    pub fn address(&self) -> u64 {
        unsafe {
            self.device
                .get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(self.raw))
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_buffer(self.raw, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

pub struct Image {
    device: ash::Device,
    pub raw: vk::Image,
    pub view: vk::ImageView,
    memory: vk::DeviceMemory,
}

/// 选择颜色图像的首个 mip 级和数组层。
pub fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1)
}

impl Image {
    /// 按尺寸、格式和用途分配二维图像及其视图。
    pub fn new(
        gpu: &Gpu,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<Self> {
        Self::new_volume(
            gpu,
            vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            },
            format,
            usage,
        )
    }

    /// 分配二维或三维图像；depth > 1 时建立三维视图，所有权与二维版本相同。
    pub(crate) fn new_volume(
        gpu: &Gpu,
        extent: vk::Extent3D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<Self> {
        let volume = extent.depth > 1;
        unsafe {
            let raw = gpu.device.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(if volume {
                        vk::ImageType::TYPE_3D
                    } else {
                        vk::ImageType::TYPE_2D
                    })
                    .format(format)
                    .extent(extent)
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(usage)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            )?;
            let mut image = Self {
                device: gpu.device.clone(),
                raw,
                view: vk::ImageView::null(),
                memory: vk::DeviceMemory::null(),
            };
            let req = gpu.device.get_image_memory_requirements(raw);
            image.memory = gpu.device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(gpu.memory_type(
                        req.memory_type_bits,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    )?),
                None,
            )?;
            gpu.device.bind_image_memory(raw, image.memory, 0)?;
            image.view = gpu.device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(raw)
                    .view_type(if volume {
                        vk::ImageViewType::TYPE_3D
                    } else {
                        vk::ImageViewType::TYPE_2D
                    })
                    .format(format)
                    .subresource_range(color_range()),
                None,
            )?;
            Ok(image)
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.raw, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// 返回不小于 value 的最小对齐值，alignment 须大于零。
pub fn align_up(value: u64, alignment: u64) -> u64 {
    value.div_ceil(alignment) * alignment
}

/// 为颜色子资源记录布局转换和内存依赖。
///
/// # Safety
/// 命令缓冲区须正在录制，图像须属于该设备，布局和访问掩码须与实际使用一致。
pub unsafe fn image_barrier(
    gpu: &Gpu,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src: (vk::PipelineStageFlags, vk::AccessFlags),
    dst: (vk::PipelineStageFlags, vk::AccessFlags),
) {
    gpu.device.cmd_pipeline_barrier(
        cmd,
        src.0,
        dst.0,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[vk::ImageMemoryBarrier::default()
            .image(image)
            .old_layout(old)
            .new_layout(new)
            .src_access_mask(src.1)
            .dst_access_mask(dst.1)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .subresource_range(color_range())],
    );
}

#[cfg(all(test, feature = "standalone"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires discrete Vulkan RT and validation layers"]
    fn upload_reaches_vram_without_a_mappable_device_heap() -> Result<()> {
        let mut gpu = Gpu::new(None, true, false, Default::default())?;
        // 在有完整 BAR 的独显上也覆盖暂存路径。改变的只是分配器可选的属性。
        let types = &mut gpu.memory.memory_types[..gpu.memory.memory_type_count as usize];
        for ty in types {
            if ty
                .property_flags
                .contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            {
                ty.property_flags &= !Buffer::mapped_flags();
            }
        }
        let bytes = b"device local upload";
        let usage = vk::BufferUsageFlags::TRANSFER_SRC;
        let dest = Buffer::upload(&mut gpu, bytes, usage)?;

        let readback = Buffer::new(&gpu, dest.size, vk::BufferUsageFlags::TRANSFER_DST, true)?;
        gpu.record(|gpu, cmd| unsafe {
            gpu.device.cmd_copy_buffer(
                cmd,
                dest.raw,
                readback.raw,
                &[vk::BufferCopy::default().size(dest.size)],
            );
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(vk::AccessFlags::HOST_READ);
            gpu.device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
        })?;
        let fence = unsafe {
            gpu.device
                .create_fence(&vk::FenceCreateInfo::default(), None)?
        };
        let mut submitted = Default::default();
        gpu.submit_commands(&mut submitted, None, fence, None)?;
        unsafe {
            gpu.device.wait_for_fences(&[fence], true, u64::MAX)?;
            gpu.device.destroy_fence(fence, None);
        }
        submitted.recycle(&gpu);
        drop(submitted);
        assert_eq!(readback.read()?, bytes);
        drop((dest, readback));
        let errors = gpu.validation_events.take().unwrap();
        drop(gpu);
        assert_eq!(errors.into_iter().count(), 0);
        Ok(())
    }
}
