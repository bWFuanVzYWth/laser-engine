//! 用八阶静态散射场在光追设备上生成原始 RGBA32F SkyView。
//! 同一队列按更新、光追的次序复用纹理和设备地址，方位或相机旋转不重建轴对称天空。
use crate::{
    Error, Result,
    compute::create_pipeline,
    gpu::{Buffer, Gpu, Image, image_barrier},
};
use ash::vk;
use atmosphere::{MAPPING_ROWS, SKY_SIZE};
type Usage = vk::BufferUsageFlags;
type ImageUsage = vk::ImageUsageFlags;
type Layout = vk::ImageLayout;
type Stage = vk::PipelineStageFlags;
type Access = vk::AccessFlags;
type Kind = vk::DescriptorType;
const KINDS: [Kind; 10] = [
    Kind::UNIFORM_BUFFER,
    Kind::STORAGE_BUFFER,
    Kind::SAMPLED_IMAGE,
    Kind::SAMPLED_IMAGE,
    Kind::SAMPLED_IMAGE,
    Kind::SAMPLED_IMAGE,
    Kind::SAMPLER,
    Kind::SAMPLED_IMAGE,
    Kind::STORAGE_BUFFER,
    Kind::STORAGE_IMAGE,
];
struct Bindings {
    device: ash::Device,
    layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    sampler: vk::Sampler,
}
impl Drop for Bindings {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device
                .destroy_pipeline_layout(self.pipeline_layout, None);
            self.device.destroy_descriptor_pool(self.pool, None);
            self.device.destroy_descriptor_set_layout(self.layout, None);
            self.device.destroy_sampler(self.sampler, None);
        }
    }
}
impl Bindings {
    fn new(gpu: &Gpu) -> Result<Self> {
        let d = &gpu.device;
        let mut b = Self {
            device: d.clone(),
            layout: Default::default(),
            pipeline_layout: Default::default(),
            pipeline: Default::default(),
            pool: Default::default(),
            set: Default::default(),
            sampler: Default::default(),
        };
        let bindings: Vec<_> = KINDS
            .iter()
            .enumerate()
            .map(|(i, &kind)| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i as u32)
                    .descriptor_type(kind)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        unsafe {
            b.layout = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let layouts = [b.layout];
            b.pipeline_layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts),
                None,
            )?;
            b.pipeline =
                create_pipeline(d, b.pipeline_layout, atmosphere::BUILD_SKY, c"build_sky")?;
            let sizes = [
                (Kind::UNIFORM_BUFFER, 1),
                (Kind::STORAGE_BUFFER, 2),
                (Kind::SAMPLED_IMAGE, 5),
                (Kind::SAMPLER, 1),
                (Kind::STORAGE_IMAGE, 1),
            ]
            .map(|(ty, descriptor_count)| vk::DescriptorPoolSize {
                ty,
                descriptor_count,
            });
            b.pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?;
            b.set = d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(b.pool)
                    .set_layouts(&layouts),
            )?[0];
            b.sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .min_filter(vk::Filter::LINEAR)
                    .mag_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
        }
        Ok(b)
    }
    fn buffer(&self, slot: usize, b: &Buffer) {
        let info = [vk::DescriptorBufferInfo::default()
            .buffer(b.raw)
            .range(b.size)];
        unsafe {
            self.device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(slot as u32)
                    .descriptor_type(KINDS[slot])
                    .buffer_info(&info)],
                &[],
            )
        };
    }
    fn image(&self, slot: usize, info: vk::DescriptorImageInfo) {
        let info = [info];
        unsafe {
            self.device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(self.set)
                    .dst_binding(slot as u32)
                    .descriptor_type(KINDS[slot])
                    .image_info(&info)],
                &[],
            )
        };
    }
}
pub(crate) struct Sky {
    bindings: Bindings,
    _fields: Vec<Image>,
    _medium: Buffer,
    params: Buffer,
    mapping: Buffer,
    image: Image,
    pixels: Buffer,
    pub(crate) key: Option<(f32, f32)>,
}
fn region(width: u32, height: u32) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1),
        )
        .image_extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
}
impl Sky {
    pub(crate) fn new(gpu: &mut Gpu, data: [&[u8]; 5]) -> Result<Self> {
        let bindings = Bindings::new(gpu)?;
        let storage = Usage::TRANSFER_DST | Usage::SHADER_DEVICE_ADDRESS | Usage::STORAGE_BUFFER;
        let params = Buffer::new(gpu, 400, storage | Usage::UNIFORM_BUFFER, false)?;
        let mapping = Buffer::new(gpu, (MAPPING_ROWS * 16) as u64, storage, false)?;
        let medium = Buffer::upload(gpu, atmosphere::MEDIUM, Usage::STORAGE_BUFFER)?;
        let pixels = Buffer::new(gpu, u64::from(SKY_SIZE).pow(2) * 16, storage, false)?;
        let image = Image::new(
            gpu,
            vk::Extent2D {
                width: SKY_SIZE,
                height: SKY_SIZE,
            },
            vk::Format::R32G32B32A32_SFLOAT,
            ImageUsage::STORAGE | ImageUsage::TRANSFER_SRC,
        )?;
        bindings.buffer(0, &params);
        bindings.buffer(1, &medium);
        bindings.buffer(8, &mapping);
        bindings.image(
            6,
            vk::DescriptorImageInfo::default().sampler(bindings.sampler),
        );
        bindings.image(
            9,
            vk::DescriptorImageInfo::default()
                .image_view(image.view)
                .image_layout(Layout::GENERAL),
        );
        let mut fields = Vec::new();
        // 输入表布局来自同版本 Parameters；纹素保持求解器原格式。
        let p = atmosphere::Parameters::earth();
        let w = p.words();
        let [h, s, oh, oa] = [w[12], w[13], w[14], w[15]];
        let low = w[21];
        let shapes = [
            (2, oa, oh, 8),
            (3, s * w[49], low * w[50], 8),
            (4, s, h, 16),
            (5, s, 1, 16),
            (7, s * 5, h - low + 1, 16),
        ];
        let mut copies = Vec::new();
        for ((slot, width, height, bpp), bytes) in shapes.into_iter().zip(data) {
            if bytes.len() as u64 != u64::from(width) * u64::from(height) * bpp {
                return Err(Error::InvalidInput("invalid Earth scattering field"));
            }
            let format = if bpp == 8 {
                vk::Format::R16G16B16A16_SFLOAT
            } else {
                vk::Format::R32G32B32A32_SFLOAT
            };
            let field = Image::new(
                gpu,
                vk::Extent2D { width, height },
                format,
                ImageUsage::SAMPLED | ImageUsage::TRANSFER_DST,
            )?;
            let src = gpu.input(bytes, 16)?;
            copies.push((
                src.raw,
                field.raw,
                region(width, height).buffer_offset(src.offset),
            ));
            bindings.image(
                slot,
                vk::DescriptorImageInfo::default()
                    .image_view(field.view)
                    .image_layout(Layout::SHADER_READ_ONLY_OPTIMAL),
            );
            fields.push(field);
        }
        gpu.record(|gpu, cmd| unsafe {
            for (src, dst, copy) in copies {
                image_barrier(
                    gpu,
                    cmd,
                    dst,
                    Layout::UNDEFINED,
                    Layout::TRANSFER_DST_OPTIMAL,
                    (Stage::TOP_OF_PIPE, Access::empty()),
                    (Stage::TRANSFER, Access::TRANSFER_WRITE),
                );
                gpu.device.cmd_copy_buffer_to_image(
                    cmd,
                    src,
                    dst,
                    Layout::TRANSFER_DST_OPTIMAL,
                    &[copy],
                );
                image_barrier(
                    gpu,
                    cmd,
                    dst,
                    Layout::TRANSFER_DST_OPTIMAL,
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    (Stage::TRANSFER, Access::TRANSFER_WRITE),
                    (Stage::COMPUTE_SHADER, Access::SHADER_READ),
                );
            }
        })?;
        Ok(Self {
            bindings,
            _fields: fields,
            _medium: medium,
            params,
            mapping,
            image,
            pixels,
            key: None,
        })
    }
    pub(crate) fn addresses(&self) -> (u64, u64, u64) {
        (
            self.params.address(),
            self.mapping.address(),
            self.pixels.address(),
        )
    }
    pub(crate) fn update(&mut self, gpu: &mut Gpu, height: f32, elevation: f32) -> Result<()> {
        let (params, map) = atmosphere::Parameters::sky_view(height, elevation);
        let all = Stage::ALL_COMMANDS;
        let rw = Access::MEMORY_READ | Access::MEMORY_WRITE;
        gpu.record(|gpu, cmd| unsafe {
            let d = &gpu.device;
            let barrier = |src, dst, from, to| {
                d.cmd_pipeline_barrier(
                    cmd,
                    src,
                    dst,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(from)
                        .dst_access_mask(to)],
                    &[],
                    &[],
                )
            };
            barrier(all, Stage::TRANSFER, rw, Access::TRANSFER_WRITE);
            d.cmd_update_buffer(
                cmd,
                self.params.raw,
                0,
                bytemuck::cast_slice(params.words()),
            );
            d.cmd_update_buffer(cmd, self.mapping.raw, 0, bytemuck::cast_slice(&map));
            barrier(
                Stage::TRANSFER,
                Stage::COMPUTE_SHADER | Stage::RAY_TRACING_SHADER_KHR,
                Access::TRANSFER_WRITE,
                Access::UNIFORM_READ | Access::SHADER_READ,
            );
            image_barrier(
                gpu,
                cmd,
                self.image.raw,
                Layout::UNDEFINED,
                Layout::GENERAL,
                (all, rw),
                (Stage::COMPUTE_SHADER, Access::SHADER_WRITE),
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.bindings.pipeline);
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.bindings.pipeline_layout,
                0,
                &[self.bindings.set],
                &[],
            );
            d.cmd_dispatch(cmd, SKY_SIZE.div_ceil(8), SKY_SIZE.div_ceil(8), 1);
            image_barrier(
                gpu,
                cmd,
                self.image.raw,
                Layout::GENERAL,
                Layout::TRANSFER_SRC_OPTIMAL,
                (Stage::COMPUTE_SHADER, Access::SHADER_WRITE),
                (Stage::TRANSFER, Access::TRANSFER_READ),
            );
            d.cmd_copy_image_to_buffer(
                cmd,
                self.image.raw,
                Layout::TRANSFER_SRC_OPTIMAL,
                self.pixels.raw,
                &[region(SKY_SIZE, SKY_SIZE)],
            );
            barrier(
                Stage::TRANSFER,
                Stage::RAY_TRACING_SHADER_KHR,
                Access::TRANSFER_WRITE,
                Access::SHADER_READ,
            );
        })?;
        self.key = Some((height, elevation));
        Ok(())
    }
}
