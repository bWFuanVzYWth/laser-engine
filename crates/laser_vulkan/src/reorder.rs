//! ash 0.38 的 Vulkan 1.3.281 头文件早于 VK_EXT_ray_tracing_invocation_reorder。
//! 以下两个 pNext 结构采用 Vulkan 注册表中扩展 582 的 C ABI。
use ash::vk;
use std::ffi::{CStr, c_void};

pub(crate) const NAME: &CStr = c"VK_EXT_ray_tracing_invocation_reorder";

#[repr(C)]
pub(crate) struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    enabled: vk::Bool32,
}
impl Features {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_581_000),
            p_next: std::ptr::null_mut(),
            enabled: enabled.into(),
        }
    }
}
// SAFETY: VkPhysicalDeviceRayTracingInvocationReorderFeaturesEXT 合法扩展这两种 pNext 链。
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}

#[repr(C)]
struct Properties {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    reordering_hint: i32,
    max_shader_binding_table_record_index: u32,
}
// SAFETY: 字段的类型和顺序与 VkPhysicalDeviceRayTracingInvocationReorderPropertiesEXT 一致。
unsafe impl vk::ExtendsPhysicalDeviceProperties2 for Properties {}

/// 调用方先检查扩展已公开。仅选择驱动报告实际执行重排的设备。
pub(crate) fn recommended(instance: &ash::Instance, physical: vk::PhysicalDevice) -> bool {
    let mut features = Features::new(false);
    let mut properties = Properties {
        s_type: vk::StructureType::from_raw(1_000_581_001),
        p_next: std::ptr::null_mut(),
        reordering_hint: 0,
        max_shader_binding_table_record_index: 0,
    };
    unsafe {
        instance.get_physical_device_features2(
            physical,
            &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut features),
        );
        if features.enabled == vk::FALSE {
            return false;
        }
        instance.get_physical_device_properties2(
            physical,
            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut properties),
        );
    }
    properties.reordering_hint == vk::RayTracingInvocationReorderModeNV::REORDER.as_raw()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RayFeatures, Result, gpu::Gpu};

    #[test]
    #[ignore = "requires Vulkan RT and validation layers"]
    fn auto_requires_ext_feature_and_reorder_hint() -> Result<()> {
        for requested in [false, true] {
            let mut gpu = Gpu::new(
                None,
                true,
                false,
                RayFeatures {
                    opacity_micromap: false,
                    shader_reorder: requested,
                },
            )?;
            let advertised = unsafe {
                gpu.instance
                    .enumerate_device_extension_properties(gpu.physical)?
            }
            .iter()
            .any(|prop| unsafe { CStr::from_ptr(prop.extension_name.as_ptr()) } == NAME);
            let recommended = advertised && recommended(&gpu.instance, gpu.physical);
            assert_eq!(gpu.shader_reorder, requested && recommended);
            println!(
                "EXT advertised={advertised}, reorder recommended={recommended}, enabled={}",
                gpu.shader_reorder
            );
            let errors = gpu.validation_events.take().unwrap();
            drop(gpu);
            assert_eq!(errors.into_iter().count(), 0);
        }
        Ok(())
    }
}
