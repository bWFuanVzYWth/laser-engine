//! 在设备上将紧凑放置流展开为 Vulkan 实例记录与同序的命中属性地址表。
use crate::{
    Result,
    gpu::{Buffer, Gpu},
};
use ash::vk;
use std::io::Cursor;

/// 表索引由本次发布的模板表解释。GPU 槽号只在本次发布内有效。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Translation {
    pub template: u32,
    pub offset: [f32; 3],
}
/// 四元数采用 xyzw，scale 为正的均匀缩放。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SimilarityInstance {
    pub template: u32,
    pub offset: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: f32,
}
/// 完整仿射变换。basis 的三列连续存储，支持非均匀缩放。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct AffineInstance {
    pub template: u32,
    pub offset: [f32; 3],
    pub basis: [f32; 9],
}
const _: () = {
    assert!(size_of::<Translation>() == 16);
    assert!(size_of::<SimilarityInstance>() == 36);
    assert!(size_of::<AffineInstance>() == 52);
};
/// 共享模板表，三段按平移、相似、仿射顺序追加到静态前缀后。
#[derive(Default, Clone, Copy)]
pub struct InstanceTransforms<'a> {
    pub translations: &'a [Translation],
    pub similarities: &'a [SimilarityInstance],
    pub affines: &'a [AffineInstance],
}
impl InstanceTransforms<'_> {
    pub(crate) fn len(self) -> usize {
        self.translations.len() + self.similarities.len() + self.affines.len()
    }
}
/// 同一覆盖内的静态实例记录常驻设备，动态帧只复制前缀并追加姿态。
pub(crate) struct Prefix {
    pub instances: Buffer,
    pub hits: Buffer,
    pub count: u32,
}
pub(crate) struct InstanceBuffers {
    source: Buffer,

    table: u64,
    pub instances: Buffer,
    pub hits: Buffer,
    count: u32,
    base: u32,
    translations: u32,
    similarities: u32,
}
pub(crate) struct Expansion {
    device: ash::Device,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
}
impl Expansion {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        let code = ash::util::read_spv(&mut Cursor::new(
            include_bytes!(concat!(env!("OUT_DIR"), "/instances.spv")).as_slice(),
        ))?;
        unsafe {
            let module = gpu
                .device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?;
            let module = scopeguard::guard(module, |h| gpu.device.destroy_shader_module(h, None));
            let ranges = [vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
                .size(56)];
            let layout = gpu.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )?;
            let layout = scopeguard::guard(layout, |h| gpu.device.destroy_pipeline_layout(h, None));
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .module(*module)
                .stage(vk::ShaderStageFlags::COMPUTE)
                .name(c"expand_instances");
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
    pub(crate) fn prepare(
        &self,
        gpu: &Gpu,
        table: u64,
        transforms: InstanceTransforms,
        base: u32,
    ) -> Result<InstanceBuffers> {
        let usage =
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | vk::BufferUsageFlags::STORAGE_BUFFER;
        let stream = |bytes: &[u8]| {
            Buffer::host_input(gpu, if bytes.is_empty() { &[0; 4] } else { bytes }, usage)
        };
        let ranges: [&[u8]; 3] = [
            bytemuck::cast_slice(transforms.translations),
            bytemuck::cast_slice(transforms.similarities),
            bytemuck::cast_slice(transforms.affines),
        ];
        let source = stream(&ranges.concat())?;

        let count = base + transforms.len() as u32;
        let usage = usage | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let instances = Buffer::new(
            gpu,
            64 * u64::from(count),
            usage | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
            false,
        )?;
        let hits = Buffer::new(gpu, 8 * u64::from(count), usage, false)?;
        Ok(InstanceBuffers {
            source,

            table,
            instances,
            hits,
            count,
            base,
            translations: transforms.translations.len() as u32,
            similarities: transforms.similarities.len() as u32,
        })
    }
    /// 缓冲区和前缀均须活到此次提交结束。屏障保证本命令缓冲内紧接的 TLAS 构建可读。
    pub(crate) fn record(
        &self,
        cmd: vk::CommandBuffer,
        buffers: &InstanceBuffers,
        prefix: Option<&Prefix>,
    ) {
        let base = prefix.map_or(0, |p| p.count);
        let count = buffers.count;
        unsafe {
            let device = &self.device;
            if let Some(prefix) = prefix {
                for (src, dst, stride) in [
                    (&prefix.instances, &buffers.instances, 64),
                    (&prefix.hits, &buffers.hits, 8),
                ] {
                    device.cmd_copy_buffer(
                        cmd,
                        src.raw,
                        dst.raw,
                        &[vk::BufferCopy::default().size(u64::from(base) * stride)],
                    );
                }
            }
            device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            for first in (base..count).step_by(65535 * 64) {
                let params = [
                    buffers.source.address(),
                    buffers.table,
                    buffers.instances.address(),
                    buffers.hits.address(),
                    u64::from(count) | (u64::from(first) << 32),
                    u64::from(buffers.base) | (u64::from(buffers.translations) << 32),
                    u64::from(buffers.similarities),
                ];
                device.cmd_push_constants(
                    cmd,
                    self.layout,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    bytemuck::cast_slice(&params),
                );
                device.cmd_dispatch(cmd, (count - first).div_ceil(64).min(65535), 1, 1);
            }
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::SHADER_WRITE | vk::AccessFlags::TRANSFER_WRITE)
                .dst_access_mask(
                    vk::AccessFlags::SHADER_READ
                        | vk::AccessFlags::TRANSFER_READ
                        | vk::AccessFlags::ACCELERATION_STRUCTURE_READ_KHR,
                );
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COMPUTE_SHADER | vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::ACCELERATION_STRUCTURE_BUILD_KHR
                    | vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR
                    | vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
        }
    }
}
impl Drop for Expansion {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
        }
    }
}
