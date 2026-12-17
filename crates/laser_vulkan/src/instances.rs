//! 在设备上将紧凑放置流展开为 Vulkan 实例记录与同序的命中属性地址表。
use crate::{
    Result,
    gpu::{Buffer, Gpu},
};
use ash::vk;
use laser_gpu::{Launch, Publish, Stage};
type Records<T> = laser_gpu::Buffer<T, Buffer>;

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
    pub instances: Records<[u32; 16]>,
    pub hits: Records<[u32; 2]>,
    pub count: u32,
}
pub(crate) struct InstanceBuffers {
    source: crate::submission::Input,
    table: u64,
    pub instances: Records<[u32; 16]>,
    pub hits: Records<[u32; 2]>,
    count: u32,
    base: u32,
    translations: u32,
    similarities: u32,
}
pub(crate) struct Expansion(crate::compute::ComputePipeline);
impl Expansion {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        Ok(Self(crate::compute::ComputePipeline::new(
            gpu,
            include_bytes!(concat!(env!("OUT_DIR"), "/instances.spv")),
            c"expand_instances",
            56,
        )?))
    }
    pub(crate) fn prepare(
        &self,
        gpu: &mut Gpu,
        table: u64,
        transforms: InstanceTransforms,
        base: u32,
    ) -> Result<InstanceBuffers> {
        let usage =
            vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS | vk::BufferUsageFlags::STORAGE_BUFFER;
        let count = u32::try_from(transforms.len())
            .ok()
            .and_then(|n| base.checked_add(n))
            .filter(|&n| n <= 1 << 24 && n > base)
            .ok_or(crate::Error::InvalidInput("invalid expansion range"))?;
        let source = gpu.input_parts(
            &[
                bytemuck::cast_slice(transforms.translations),
                bytemuck::cast_slice(transforms.similarities),
                bytemuck::cast_slice(transforms.affines),
            ],
            16,
        )?;
        let usage = usage | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let instances = gpu.scene_buffer(
            64 * u64::from(count),
            usage | vk::BufferUsageFlags::ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_KHR,
        )?;
        let hits = gpu.scene_buffer(8 * u64::from(count), usage)?;
        Ok(InstanceBuffers {
            source,
            table,
            instances: Records::new(instances, count)
                .map_err(|_| crate::Error::InvalidInput("instance capacity"))?,
            hits: Records::new(hits, count)
                .map_err(|_| crate::Error::InvalidInput("hit capacity"))?,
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
        buffers: &mut InstanceBuffers,
        prefix: Option<&Prefix>,
    ) {
        let base = buffers.base;
        let count = buffers.count;
        debug_assert_eq!(prefix.map_or(0, |p| p.count), base);
        if let Some(prefix) = prefix {
            copy_prefix(&self.0.device, cmd, &prefix.instances, &buffers.instances);
            copy_prefix(&self.0.device, cmd, &prefix.hits, &buffers.hits);
        }
        for (first, groups) in laser_gpu::batches::<64>(base..count) {
            let step = Stage {
                kernel: &self.0,
                inputs: (
                    &buffers.source,
                    buffers.table,
                    [
                        u64::from(count) | (u64::from(first) << 32),
                        u64::from(base) | (u64::from(buffers.translations) << 32),
                        u64::from(buffers.similarities),
                    ],
                ),
                outputs: (&mut buffers.instances, &mut buffers.hits),
                launch: Launch::Direct(groups),
                publish: Publish::Independent,
            };
            crate::compute::record(
                cmd,
                step,
                |(source, table, [range, translations, similarities]), (instances, hits)| {
                    [
                        source.address(),
                        table,
                        instances.view().storage().address(),
                        hits.view().storage().address(),
                        range,
                        translations,
                        similarities,
                    ]
                },
            );
        }
        crate::compute::publish(
            &self.0.device,
            cmd,
            Publish::Extension(crate::compute::Consumer::Acceleration),
        );
    }
}

// 静态记录与动态输出共享元素类型，按逻辑前缀复制，不包含池内余量。
fn copy_prefix<T: bytemuck::Pod>(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    src: &Records<T>,
    dst: &Records<T>,
) {
    let src = src.view();
    let dst = dst
        .view()
        .slice(0..src.len())
        .expect("validated instance prefix");
    unsafe {
        device.cmd_copy_buffer(
            cmd,
            src.storage().raw,
            dst.storage().raw,
            &[vk::BufferCopy::default().size(src.bytes())],
        );
    }
}
