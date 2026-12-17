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
/// 后端把通用的阶段依赖翻译为队列屏障。光追加速结构只在 Vulkan 扩展中出现。
pub(crate) enum Consumer {
    Acceleration,
}

/// 绑定一次计算。调用方保证输入输出属于本设备，命令与资源寿命覆盖提交。
pub(crate) fn record<I, O, P: bytemuck::Pod>(
    cmd: vk::CommandBuffer,
    step: laser_gpu::Stage<
        &ComputePipeline,
        I,
        O,
        laser_gpu::BufferView<'_, [u32; 3], crate::gpu::Buffer>,
        Consumer,
    >,
    encode: fn(I, O) -> P,
) {
    let k = step.kernel;
    let params = encode(step.inputs, step.outputs);
    let d = &k.device;
    unsafe {
        d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, k.pipeline);
        d.cmd_push_constants(
            cmd,
            k.layout,
            vk::ShaderStageFlags::COMPUTE,
            0,
            bytemuck::bytes_of(&params),
        );
        match step.launch {
            laser_gpu::Launch::Direct([x, y, z]) => d.cmd_dispatch(cmd, x, y, z),
            laser_gpu::Launch::Indirect(args) => {
                debug_assert!(
                    args.len() == 1
                        && args
                            .storage()
                            .usage
                            .contains(vk::BufferUsageFlags::INDIRECT_BUFFER)
                );
                d.cmd_dispatch_indirect(cmd, args.storage().raw, args.offset());
            }
        }
    }
    publish(d, cmd, step.publish);
}

/// 将之前尚未发布的计算写入一起提供给后继。前缀复制与展开后的实例共享同一屏障。
pub(crate) fn publish(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    dependency: laser_gpu::Publish<Consumer>,
) {
    use ash::vk::{AccessFlags as A, PipelineStageFlags as S};
    use laser_gpu::Publish::*;
    let mut src = S::COMPUTE_SHADER;
    let mut writes = A::SHADER_WRITE;
    let (dst, reads) = match dependency {
        Independent => return,
        Compute => (S::COMPUTE_SHADER, A::SHADER_READ),
        ComputeWrite => (S::COMPUTE_SHADER, A::SHADER_READ | A::SHADER_WRITE),
        Commands => (
            S::COMPUTE_SHADER | S::DRAW_INDIRECT,
            A::SHADER_READ | A::INDIRECT_COMMAND_READ,
        ),
        Fragment => (S::FRAGMENT_SHADER, A::SHADER_READ),
        Draw => (S::VERTEX_SHADER | S::FRAGMENT_SHADER, A::SHADER_READ),
        Extension(Consumer::Acceleration) => {
            src |= S::TRANSFER;
            writes |= A::TRANSFER_WRITE;
            (
                S::ACCELERATION_STRUCTURE_BUILD_KHR | S::RAY_TRACING_SHADER_KHR | S::TRANSFER,
                A::SHADER_READ | A::TRANSFER_READ | A::ACCELERATION_STRUCTURE_READ_KHR,
            )
        }
    };
    unsafe {
        d.cmd_pipeline_barrier(
            cmd,
            src,
            dst,
            vk::DependencyFlags::empty(),
            &[vk::MemoryBarrier::default()
                .src_access_mask(writes)
                .dst_access_mask(reads)],
            &[],
            &[],
        );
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
