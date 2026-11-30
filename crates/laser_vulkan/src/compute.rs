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
        let code = ash::util::read_spv(&mut Cursor::new(spirv))?;
        unsafe {
            let module = gpu
                .device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
            let module = scopeguard::guard(module, |h| gpu.device.destroy_shader_module(h, None));
            let ranges = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(push_size)];
            let layout = gpu.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )?;
            let layout = scopeguard::guard(layout, |h| gpu.device.destroy_pipeline_layout(h, None));
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .module(*module)
                .stage(vk::ShaderStageFlags::COMPUTE)
                .name(entry);
            let pipeline = gpu
                .device
                .create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default()
                        .stage(stage)
                        .layout(*layout)],
                    None,
                )
                .map_err(|(handles, e)| {
                    for h in handles {
                        gpu.device.destroy_pipeline(h, None);
                    }
                    e
                })?[0];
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
