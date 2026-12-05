//! 启动时在光追设备求解完整四维散射场，再生成原始 RGBA32F SkyView。
//! 同一队列按更新、光追的次序复用纹理和设备地址，方位或相机旋转不重建轴对称天空。
use crate::{
    Result,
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
pub(crate) struct Bindings {
    kinds: Vec<Kind>,
    device: ash::Device,
    layout: vk::DescriptorSetLayout,
    pub(crate) pipeline_layout: vk::PipelineLayout,
    pub(crate) pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    pub(crate) set: vk::DescriptorSet,
    pub(crate) sampler: vk::Sampler,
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
        Self::create(gpu, &KINDS, atmosphere::BUILD_SKY, c"build_sky", 1)
    }
    pub(crate) fn create(
        gpu: &Gpu,
        kinds: &[Kind],
        shader: &[u8],
        entry: &std::ffi::CStr,
        capacity: u32,
    ) -> Result<Self> {
        let d = &gpu.device;
        let mut b = Self {
            kinds: kinds.to_vec(),
            device: d.clone(),
            layout: Default::default(),
            pipeline_layout: Default::default(),
            pipeline: Default::default(),
            pool: Default::default(),
            set: Default::default(),
            sampler: Default::default(),
        };
        let bindings: Vec<_> = kinds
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
            b.pipeline = create_pipeline(d, b.pipeline_layout, shader, entry)?;
            let sizes: Vec<_> = kinds
                .iter()
                .map(|&ty| vk::DescriptorPoolSize {
                    ty,
                    descriptor_count: capacity,
                })
                .collect();
            b.pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(capacity)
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
    pub(crate) fn allocate_set(&self) -> Result<vk::DescriptorSet> {
        Ok(unsafe {
            self.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&[self.layout]),
            )?
        }[0])
    }
    pub(crate) fn buffer(&self, slot: usize, b: &Buffer) {
        self.buffer_set(self.set, slot, b);
    }
    pub(crate) fn buffer_set(&self, set: vk::DescriptorSet, slot: usize, b: &Buffer) {
        let info = [vk::DescriptorBufferInfo::default()
            .buffer(b.raw)
            .range(b.size)];
        unsafe {
            self.device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(slot as u32)
                    .descriptor_type(self.kinds[slot])
                    .buffer_info(&info)],
                &[],
            )
        };
    }
    pub(crate) fn image(&self, slot: usize, info: vk::DescriptorImageInfo) {
        self.image_set(self.set, slot, info);
    }
    pub(crate) fn image_set(
        &self,
        set: vk::DescriptorSet,
        slot: usize,
        info: vk::DescriptorImageInfo,
    ) {
        let info = [info];
        unsafe {
            self.device.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(slot as u32)
                    .descriptor_type(self.kinds[slot])
                    .image_info(&info)],
                &[],
            )
        };
    }
}
pub(crate) struct Sky {
    model: atmosphere::Parameters,
    bindings: Bindings,
    _fields: Vec<Image>,
    tau_readback: Option<Buffer>,
    pub(crate) tau: Vec<u8>,
    _medium: Buffer,
    params: Buffer,
    mapping: Buffer,
    image: Image,
    pixels: Buffer,
    pub(crate) key: Option<(f32, f32, bool)>,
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
    /// 只读借出同一求解的物理表与完整多重散射场；由 Sky 保活至 RT 会话结束。
    pub(crate) fn bind_volume(&self, set: vk::DescriptorSet, group: u32) {
        let buffers = [
            vk::DescriptorBufferInfo::default()
                .buffer(self.params.raw)
                .range(self.params.size),
            vk::DescriptorBufferInfo::default()
                .buffer(self._medium.raw)
                .range(self._medium.size),
        ];
        let images = [0, 1, 2, 4].map(|i| {
            vk::DescriptorImageInfo::default()
                .image_view(self._fields[i].view)
                .image_layout(Layout::GENERAL)
        });
        let mut writes: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, info)| {
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(25 + i as u32)
                    .dst_array_element(group)
                    .descriptor_type(if i == 0 {
                        Kind::UNIFORM_BUFFER
                    } else {
                        Kind::STORAGE_BUFFER
                    })
                    .buffer_info(std::slice::from_ref(info))
            })
            .collect();
        writes.extend(images.iter().enumerate().map(|(i, info)| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(27 + i as u32)
                .dst_array_element(group)
                .descriptor_type(Kind::SAMPLED_IMAGE)
                .image_info(std::slice::from_ref(info))
        }));
        let sampler = [vk::DescriptorImageInfo::default().sampler(self.bindings.sampler)];
        if group == 0 {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(31)
                    .descriptor_type(Kind::SAMPLER)
                    .image_info(&sampler),
            );
        }
        unsafe {
            self.bindings.device.update_descriptor_sets(&writes, &[]);
        }
    }

    pub(crate) fn new(gpu: &mut Gpu) -> Result<Self> {
        Self::with_model(gpu, atmosphere::Parameters::earth(), atmosphere::MEDIUM)
    }
    pub(crate) fn new_spectral(gpu: &mut Gpu, group: usize) -> Result<Self> {
        let model = atmosphere::Parameters::spectral_group(group).ok_or(
            crate::Error::InvalidInput("invalid atmosphere spectral group"),
        )?;
        Self::with_model(gpu, model, atmosphere::SPECTRAL_MEDIA[group])
    }
    fn with_model(
        gpu: &mut Gpu,
        model: atmosphere::Parameters,
        medium_data: &[u8],
    ) -> Result<Self> {
        let bindings = Bindings::new(gpu)?;
        let storage = Usage::TRANSFER_DST | Usage::SHADER_DEVICE_ADDRESS | Usage::STORAGE_BUFFER;
        let params = Buffer::new(gpu, 400, storage | Usage::UNIFORM_BUFFER, false)?;
        let mapping = Buffer::new(gpu, (MAPPING_ROWS * 16) as u64, storage, false)?;
        let medium = Buffer::upload(gpu, medium_data, Usage::STORAGE_BUFFER)?;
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
        let (fields, tau_readback) = crate::sky_solve::initialize(gpu, &medium, &model)?;
        for (slot, field) in [2, 3, 4, 5, 7].into_iter().zip(&fields) {
            bindings.image(
                slot,
                vk::DescriptorImageInfo::default()
                    .image_view(field.view)
                    .image_layout(Layout::GENERAL),
            );
        }
        Ok(Self {
            model,
            bindings,
            _fields: fields,
            tau_readback: Some(tau_readback),
            tau: Vec::new(),
            _medium: medium,
            params,
            mapping,
            image,
            pixels,
            key: None,
        })
    }
    pub(crate) fn finish_initialization(&mut self) -> Result<()> {
        if let Some(readback) = &self.tau_readback {
            self.tau = readback.read()?;
            self.tau_readback = None;
        }
        Ok(())
    }
    pub(crate) fn sun_spectrum(&self, h: f32, mu: f32, scale: f32) -> [f32; 4] {
        let p = self.model;
        let words = p.words();
        let radius = f32::from_bits(words[11]);
        let horizon = -(h * (2. * radius + h)).sqrt() / (radius + h);
        let angle = p.sun_angular_radius();
        let mut disk = [0.; 4];
        let spectrum = p.solar_irradiance();
        let projected_area = std::f32::consts::PI * angle.sin().powi(2);
        // 与 atmosphere_sampling::sun_transmittance 的非线性节点和半纹素约定相同。
        let segments = &words[64..88];
        let seg = (0..5)
            .take_while(|i| h.sqrt() > f32::from_bits(segments[4 * i]))
            .count();
        let height = (h.sqrt() * f32::from_bits(segments[4 * seg + 1])
            + f32::from_bits(segments[4 * seg + 2]))
        .clamp(0., 1.);
        let width = words[15] as usize;
        let x = ((mu - horizon) / (1. - horizon)).clamp(0., 1.).cbrt() * (width - 1) as f32;
        let y = height * (words[14] - 1) as f32;
        let ix = (x as usize).min(width - 2);
        let iy = (y as usize).min(words[14] as usize - 2);
        for k in 0..4 {
            let tau = |i, j| {
                let o: usize = 8 * (j * width + i) + 2 * k;
                half::f16::from_le_bytes(self.tau[o..o + 2].try_into().unwrap()).to_f32()
            };
            let at = |j| tau(ix, j) + (x - ix as f32) * (tau(ix + 1, j) - tau(ix, j));
            let optical = at(iy) + (y - iy as f32) * (at(iy + 1) - at(iy));
            let radiance = scale * spectrum[k] * (-optical).exp() / projected_area;
            disk[k] = radiance;
        }
        disk.map(|c| c.max(0.))
    }
    pub(crate) fn sun_radiance(&self, h: f32, mu: f32, scale: f32) -> [f32; 3] {
        let spectrum = self.sun_spectrum(h, mu, scale);
        let matrix = self.model.spectral_to_rgb();
        std::array::from_fn(|c| {
            (0..4)
                .map(|k| spectrum[k] * matrix[k][c])
                .sum::<f32>()
                .max(0.)
        })
    }
    pub(crate) fn addresses(&self) -> (u64, u64, u64) {
        (
            self.params.address(),
            self.mapping.address(),
            self.pixels.address(),
        )
    }
    pub(crate) fn update(
        &mut self,
        gpu: &mut Gpu,
        height: f32,
        elevation: f32,
        spectral: bool,
    ) -> Result<()> {
        let (mut params, map) = self.model.at_view(height, elevation);
        params.set_spectral_sky(spectral);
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
        self.key = Some((height, elevation, spectral));
        Ok(())
    }
}
