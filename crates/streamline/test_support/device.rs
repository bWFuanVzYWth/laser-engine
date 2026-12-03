use ash::{vk, vk::Handle};
use scopeguard::guard;
use std::{ffi::CStr, path::Path};
use streamline::{Application, Hooking, Init, Process, Runtime};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

unsafe extern "system" fn validation_message(
    _: vk::DebugUtilsMessageSeverityFlagsEXT,
    _: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    user: *mut std::ffi::c_void,
) -> vk::Bool32 {
    let message = unsafe { CStr::from_ptr((*data).p_message) }.to_string_lossy();
    if !streamline::is_ngx_clear_sync_diagnostic(&message) {
        let errors = unsafe { &*user.cast::<std::sync::mpsc::Sender<()>>() };
        let _ = errors.send(());
    }
    eprintln!("Vulkan validation: {message}");
    vk::FALSE
}

pub fn with_device<T>(
    mode: Hooking,
    validate: bool,
    run: impl FnOnce(&TestDevice, &mut Runtime<'_>) -> Result<T>,
) -> Result<T> {
    unsafe {
        let app = Application {
            engine_version: c"laser-engine GPU fixture",
            project_id: c"7d79286f-4a68-405d-a8ed-4acba40da614",
        };
        let mut process = Process::from_directory(app, mode, Path::new(env!("OUT_DIR")))?;
        let entry = match process.interposer_path() {
            Some(path) => ash::Entry::load_from(path)?,
            None => ash::Entry::load()?,
        };
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let (errors, reports) = std::sync::mpsc::channel::<()>();
        let layers = [c"VK_LAYER_KHRONOS_validation".as_ptr()];
        let extensions = [ash::ext::debug_utils::NAME.as_ptr()];
        let mut debug = vk::DebugUtilsMessengerCreateInfoEXT::default()
            .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
            .message_type(
                vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                    | vk::DebugUtilsMessageTypeFlagsEXT::GENERAL,
            )
            .pfn_user_callback(Some(validation_message))
            .user_data(std::ptr::from_ref(&errors).cast_mut().cast());
        let mut create = vk::InstanceCreateInfo::default().application_info(&app);
        if validate {
            create = create
                .enabled_layer_names(&layers)
                .enabled_extension_names(&extensions)
                .push_next(&mut debug);
        }
        let instance = entry.create_instance(&create, None)?;
        let instance = guard(instance, |instance| instance.destroy_instance(None));
        let debug_api = ash::ext::debug_utils::Instance::new(&entry, &instance);
        let messenger = if validate {
            Some(guard(
                debug_api.create_debug_utils_messenger(&debug, None)?,
                |m| debug_api.destroy_debug_utils_messenger(m, None),
            ))
        } else {
            None
        };
        let flags = vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE;
        let (physical, family) = instance
            .enumerate_physical_devices()?
            .into_iter()
            .filter(|&p| instance.get_physical_device_properties(p).vendor_id == 0x10de)
            .find_map(|p| {
                instance
                    .get_physical_device_queue_family_properties(p)
                    .iter()
                    .position(|q| q.queue_flags.contains(flags))
                    .map(|i| (p, i as u32))
            })
            .ok_or("no NVIDIA graphics/compute queue")?;
        eprintln!(
            "GPU: {}",
            CStr::from_ptr(
                instance
                    .get_physical_device_properties(physical)
                    .device_name
                    .as_ptr()
            )
            .to_string_lossy()
        );
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&[1.])];
        let extensions = streamline::DEVICE_EXTENSIONS.map(CStr::as_ptr);
        let core = vk::PhysicalDeviceFeatures::default()
            .shader_storage_image_extended_formats(true)
            .shader_storage_image_write_without_format(true);
        let mut core12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .descriptor_indexing(true)
            .buffer_device_address(true);
        let mut core13 = vk::PhysicalDeviceVulkan13Features::default()
            .private_data(true)
            .synchronization2(true);
        let device = instance.create_device(
            physical,
            &vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&extensions)
                .enabled_features(&core)
                .push_next(&mut core12)
                .push_next(&mut core13),
            None,
        )?;
        let device = guard(device, |device| device.destroy_device(None));
        let init = Init {
            instance: instance.handle().as_raw(),
            physical_device: physical.as_raw(),
            device: device.handle().as_raw(),
            queue_family: family,
            queue_index: 0,
        };
        let result = (|| {
            let mut runtime = process.attach(init)?;
            let fixture = TestDevice {
                instance: &instance,
                device: &device,
                physical,
                family,
            };
            let result = run(&fixture, &mut runtime);
            device.device_wait_idle()?;
            runtime.close()?;
            result
        })();
        process.close()?;
        drop(device);
        drop(messenger);
        drop(instance);
        let count = reports.try_iter().count();
        if count > 0 {
            return Err(format!("{count} Vulkan validation errors").into());
        }
        result
    }
}

pub struct TestDevice<'a> {
    instance: &'a ash::Instance,
    device: &'a ash::Device,
    physical: vk::PhysicalDevice,
    family: u32,
}
unsafe extern "C" {
    fn rr_test_frames(
        get_proc: vk::PFN_vkGetDeviceProcAddr,
        memory: vk::PFN_vkGetPhysicalDeviceMemoryProperties,
        physical: vk::PhysicalDevice,
        device: vk::Device,
        family: u32,
        runtime: *mut std::ffi::c_void,
        evaluate: unsafe extern "C" fn(
            *mut std::ffi::c_void,
            &streamline::Frame,
            *const streamline::Resource,
        ) -> i32,
        size: Size,
        use_mask: bool,
        iterations: u64,
        elapsed: &mut u64,
    ) -> i32;
}
#[repr(C)]
struct Size {
    width: u32,
    height: u32,
}
impl TestDevice<'_> {
    pub fn frames(
        &self,
        runtime: &mut Runtime<'_>,
        input: [u32; 2],
        use_mask: bool,
        iterations: u64,
    ) -> Result<std::time::Duration> {
        unsafe extern "C" fn evaluate(
            data: *mut std::ffi::c_void,
            frame: &streamline::Frame,
            mask: *const streamline::Resource,
        ) -> i32 {
            let runtime = unsafe { &mut *data.cast::<Runtime<'_>>() };
            match unsafe { runtime.evaluate(frame, mask.as_ref()) } {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{e}");
                    e.source.code
                }
            }
        }
        let mut elapsed = 0;
        let code = unsafe {
            rr_test_frames(
                self.instance.fp_v1_0().get_device_proc_addr,
                self.instance
                    .fp_v1_0()
                    .get_physical_device_memory_properties,
                self.physical,
                self.device.handle(),
                self.family,
                std::ptr::from_mut(runtime).cast(),
                evaluate,
                Size {
                    width: input[0],
                    height: input[1],
                },
                use_mask,
                iterations,
                &mut elapsed,
            )
        };
        if code != 0 {
            return Err(format!("RR frame fixture failed ({code})").into());
        }
        Ok(std::time::Duration::from_nanos(elapsed))
    }
}
