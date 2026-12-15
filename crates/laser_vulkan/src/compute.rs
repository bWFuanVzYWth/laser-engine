use crate::{Result, gpu::Gpu};
use ash::vk;
use std::io::Cursor;
pub(crate) struct ComputePipeline {
    pub(crate) device: ash::Device,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) pipeline: vk::Pipeline,
}
impl ComputePipeline {
    pub(crate) fn new(
        gpu: &Gpu,
        spirv: &[u8],
        entry: &std::ffi::CStr,
        push_size: u32,
    ) -> Result<Self> {
        unsafe {
            let ranges = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(push_size)];
            let layout = gpu.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )?;
            let layout = scopeguard::guard(layout, |h| gpu.device.destroy_pipeline_layout(h, None));
            let pipeline = build_pipeline(
                &gpu.device,
                *layout,
                spirv,
                entry,
                gpu.executable_statistics,
            )?;
            if gpu.executable_statistics
                && let Ok(stats) = crate::evidence::compiler_statistics(gpu, pipeline)
            {
                eprintln!("Compute {entry:?} ({} SPIR-V bytes) {stats}", spirv.len());
            }
            Ok(Self {
                device: gpu.device.clone(),
                layout: scopeguard::ScopeGuard::into_inner(layout),
                pipeline,
            })
        }
    }
}
impl Drop for ComputePipeline {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
        }
    }
}

/// layout 必须与同设备 SPIR-V 的描述符、推送常量兼容，成功时调用方接管管线。
pub(crate) fn create_pipeline(
    device: &ash::Device,
    layout: vk::PipelineLayout,
    spirv: &[u8],
    entry: &std::ffi::CStr,
) -> Result<vk::Pipeline> {
    build_pipeline(device, layout, spirv, entry, false)
}
fn build_pipeline(
    device: &ash::Device,
    layout: vk::PipelineLayout,
    spirv: &[u8],
    entry: &std::ffi::CStr,
    stats: bool,
) -> Result<vk::Pipeline> {
    let code = ash::util::read_spv(&mut Cursor::new(spirv))?;
    unsafe {
        let module = device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
        let module = scopeguard::guard(module, |h| device.destroy_shader_module(h, None));
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .module(*module)
            .stage(vk::ShaderStageFlags::COMPUTE)
            .name(entry);
        let pipeline = device
            .create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .flags(if stats {
                        vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR
                    } else {
                        vk::PipelineCreateFlags::empty()
                    })
                    .stage(stage)
                    .layout(layout)],
                None,
            )
            .map_err(|(handles, e)| {
                for h in handles {
                    device.destroy_pipeline(h, None);
                }
                e
            })?[0];
        Ok(pipeline)
    }
}
