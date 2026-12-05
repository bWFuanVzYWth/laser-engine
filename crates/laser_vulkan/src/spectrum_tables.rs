//! 由光追会话独占的RGB 光谱系数和 CIE/D65 观察者表。
use crate::{
    Error, Result,
    gpu::{Buffer, Gpu, Image, image_barrier},
};
use ash::vk;

pub(crate) struct SpectrumTables {
    device: ash::Device,
    scalars: Buffer,
    volume: Image,
    lookup: Image,
    sampler: vk::Sampler,
}

impl Drop for SpectrumTables {
    fn drop(&mut self) {
        unsafe { self.device.destroy_sampler(self.sampler, None) };
    }
}

impl SpectrumTables {
    pub(crate) fn new(
        gpu: &mut Gpu,
        scalars: &[f32],
        size: [u32; 3],
        rgba32: &[u8],
        lookup: ([u32; 2], &[u8]),
    ) -> Result<Self> {
        let bytes = size
            .into_iter()
            .try_fold(16u64, |n, d| n.checked_mul(u64::from(d)));
        let lookup_bytes = lookup
            .0
            .into_iter()
            .try_fold(16u64, |n, d| n.checked_mul(u64::from(d)));
        if scalars.is_empty()
            || size.contains(&0)
            || size[2] < 2
            || bytes != Some(rgba32.len() as u64)
            || lookup.0.contains(&0)
            || lookup_bytes != Some(lookup.1.len() as u64)
        {
            return Err(Error::InvalidInput("invalid shader table dimensions"));
        }
        let format = vk::Format::R32G32B32A32_SFLOAT;
        let limits = unsafe { gpu.instance.get_physical_device_properties(gpu.physical) }.limits;
        if size.into_iter().any(|d| d > limits.max_image_dimension3_d)
            || lookup
                .0
                .into_iter()
                .any(|d| d > limits.max_image_dimension2_d)
            || std::mem::size_of_val(scalars) as u64 > u64::from(limits.max_storage_buffer_range)
        {
            return Err(Error::InvalidInput("shader tables exceed device limits"));
        }
        let props = unsafe {
            gpu.instance
                .get_physical_device_format_properties(gpu.physical, format)
        };
        let required = vk::FormatFeatureFlags::SAMPLED_IMAGE
            | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR
            | vk::FormatFeatureFlags::TRANSFER_DST;
        if !props.optimal_tiling_features.contains(required) {
            return Err(Error::ImageFormat(format));
        }
        let scalars = Buffer::upload(
            gpu,
            bytemuck::cast_slice(scalars),
            vk::BufferUsageFlags::STORAGE_BUFFER,
        )?;
        let extent = vk::Extent3D {
            width: size[0],
            height: size[1],
            depth: size[2],
        };
        let volume = Image::new_volume(
            gpu,
            extent,
            format,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let lookup_image = Image::new(
            gpu,
            vk::Extent2D {
                width: lookup.0[0],
                height: lookup.0[1],
            },
            format,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let sampler = unsafe {
            gpu.device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .min_filter(vk::Filter::LINEAR)
                    .mag_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?
        };
        let tables = Self {
            device: gpu.device.clone(),
            scalars,
            volume,
            lookup: lookup_image,
            sampler,
        };
        for (image, bytes, extent) in [
            (&tables.volume, rgba32, extent),
            (
                &tables.lookup,
                lookup.1,
                vk::Extent3D {
                    width: lookup.0[0],
                    height: lookup.0[1],
                    depth: 1,
                },
            ),
        ] {
            let staging = gpu.input(bytes, 16)?;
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
                    .image_extent(extent);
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
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    transfer,
                    (
                        vk::PipelineStageFlags::RAY_TRACING_SHADER_KHR,
                        vk::AccessFlags::SHADER_READ,
                    ),
                );
            })?;
        }
        Ok(tables)
    }

    pub(crate) fn bind(&self, set: vk::DescriptorSet) {
        let buffer = [vk::DescriptorBufferInfo::default()
            .buffer(self.scalars.raw)
            .range(self.scalars.size)];
        let image = [vk::DescriptorImageInfo::default()
            .image_view(self.volume.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let sampler = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
        let lookup = [vk::DescriptorImageInfo::default()
            .image_view(self.lookup.view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(24)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&lookup),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(22)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&buffer),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(21)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&image),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(23)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&sampler),
        ];
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
    }
}
