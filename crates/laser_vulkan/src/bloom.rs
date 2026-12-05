//! 圆孔滤镜的原生录制适配。会话独占管线和工作金字塔，逐帧只录制固定派发。
//! 保留原始 HDR film 与时序历史，滤镜输出仅交给测光和显示转换。
use crate::{
    Result,
    compute::create_pipeline,
    gpu::{Gpu, Image, image_barrier},
};
use ash::vk;

pub(crate) struct Bloom {
    device: ash::Device,
    descriptor_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipelines: Vec<vk::Pipeline>,
    view: Option<View>,
}

struct Pass {
    pipeline: usize,
    set: vk::DescriptorSet,
    groups: [u32; 2],
}

struct View {
    device: ash::Device,
    pool: vk::DescriptorPool,
    images: Vec<Image>,
    passes: Vec<Pass>,
    source: vk::ImageView,
    extent: vk::Extent2D,
}

impl Bloom {
    pub(crate) fn new(gpu: &Gpu, format: vk::Format) -> Result<Self> {
        let bindings = [
            vk::DescriptorType::SAMPLED_IMAGE,
            vk::DescriptorType::STORAGE_IMAGE,
            vk::DescriptorType::SAMPLED_IMAGE,
        ];
        let bindings: Vec<_> = bindings
            .into_iter()
            .enumerate()
            .map(|(i, ty)| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i as u32)
                    .descriptor_type(ty)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let device = &gpu.device;
        unsafe {
            let descriptor_layout = device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            let descriptor_layout = scopeguard::guard(descriptor_layout, |h| {
                device.destroy_descriptor_set_layout(h, None)
            });
            let layout = device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&[*descriptor_layout]),
                None,
            )?;
            let mut result = Self {
                device: device.clone(),
                descriptor_layout: scopeguard::ScopeGuard::into_inner(descriptor_layout),
                layout,
                pipelines: Vec::with_capacity(5),
                view: None,
            };
            let mut shaders = circular_bloom::Filter::SHADERS;
            if format == vk::Format::R16G16B16A16_SFLOAT {
                shaders[4] = circular_bloom::Filter::COMPOSITE_FP16;
            }
            for shader in shaders {
                result
                    .pipelines
                    .push(create_pipeline(device, layout, shader.spirv, shader.entry)?);
            }
            Ok(result)
        }
    }

    /// 前一帧 fence 完成后调用。相同尺寸和源视图保留全部绑定与工作图。
    pub(crate) fn prepare(
        &mut self,
        gpu: &mut Gpu,
        extent: vk::Extent2D,
        source: vk::ImageView,
        format: vk::Format,
    ) -> Result<bool> {
        if self
            .view
            .as_ref()
            .is_some_and(|v| v.extent == extent && v.source == source)
        {
            return Ok(false);
        }
        let view = View::new(gpu, self.descriptor_layout, extent, source, format)?;
        if let Some(old) = self.view.replace(view) {
            gpu.retire(old);
        }
        Ok(true)
    }

    pub(crate) fn output(&self) -> vk::ImageView {
        self.view
            .as_ref()
            .expect("prepared bloom view")
            .images
            .last()
            .expect("bloom output")
            .view
    }

    /// 输入已由 RT／RR 写完；所有图像保持 GENERAL，输出保留输入方向和 alpha。
    pub(crate) unsafe fn record(&self, cmd: vk::CommandBuffer) {
        let device = &self.device;
        let view = self.view.as_ref().expect("prepared bloom view");
        unsafe {
            for pass in &view.passes {
                device.cmd_pipeline_barrier(
                    cmd,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::COMPUTE_SHADER,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(
                            vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                        )
                        .dst_access_mask(
                            vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                        )],
                    &[],
                    &[],
                );
                device.cmd_bind_pipeline(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.pipelines[pass.pipeline],
                );
                device.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.layout,
                    0,
                    &[pass.set],
                    &[],
                );
                device.cmd_dispatch(cmd, pass.groups[0], pass.groups[1], 1);
            }
            device.cmd_pipeline_barrier(
                cmd,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::SHADER_WRITE)
                    .dst_access_mask(vk::AccessFlags::SHADER_READ)],
                &[],
                &[],
            );
        }
    }
}

impl View {
    fn new(
        gpu: &mut Gpu,
        descriptor_layout: vk::DescriptorSetLayout,
        extent: vk::Extent2D,
        source: vk::ImageView,
        format: vk::Format,
    ) -> Result<Self> {
        const LEVELS: usize = circular_bloom::Filter::LEVEL_COUNT;
        let mut images = Vec::with_capacity(LEVELS);
        let mut nominal = [extent.width, extent.height].map(|n| n.div_ceil(2));
        let mut extents = Vec::with_capacity(LEVELS);
        for _ in 2..=LEVELS {
            nominal = nominal.map(|n| n.div_ceil(2));
            extents.push(vk::Extent2D {
                width: nominal[0] + 4,
                height: nominal[1] + 4,
            });
        }
        extents.push(extent);
        for (i, &size) in extents.iter().enumerate() {
            images.push(Image::new(
                gpu,
                size,
                if i + 1 == LEVELS {
                    format
                } else {
                    vk::Format::R32G32B32A32_SFLOAT
                },
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE,
            )?);
        }
        let count = (LEVELS - 1 + (LEVELS - 2).div_ceil(2) + 1) as u32;
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 2 * count,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_IMAGE,
                descriptor_count: count,
            },
        ];
        let pool = unsafe {
            gpu.device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(count)
                    .pool_sizes(&sizes),
                None,
            )?
        };
        let mut result = Self {
            device: gpu.device.clone(),
            pool,
            images,
            passes: Vec::with_capacity(count as usize),
            source,
            extent,
        };
        for i in 2..=LEVELS {
            result.pass(
                descriptor_layout,
                if i == 2 { 0 } else { 1 },
                if i == 2 {
                    source
                } else {
                    result.images[i - 3].view
                },
                i - 2,
                source,
                [8, if i == 2 { 4 } else { 8 }],
                &extents,
            )?;
        }
        let mut coarse = LEVELS;
        while coarse > 2 {
            let (fine, pipeline, detail) = if coarse == LEVELS || coarse == 3 {
                (coarse - 1, 2, source)
            } else {
                (coarse - 2, 3, result.images[coarse - 3].view)
            };
            result.pass(
                descriptor_layout,
                pipeline,
                result.images[coarse - 2].view,
                fine - 2,
                detail,
                [16, 16],
                &extents,
            )?;
            coarse = fine;
        }
        result.pass(
            descriptor_layout,
            4,
            result.images[0].view,
            LEVELS - 1,
            source,
            [16, 16],
            &extents,
        )?;
        gpu.record(|gpu, cmd| unsafe {
            for image in &result.images {
                image_barrier(
                    gpu,
                    cmd,
                    image.raw,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::GENERAL,
                    (
                        vk::PipelineStageFlags::TOP_OF_PIPE,
                        vk::AccessFlags::empty(),
                    ),
                    (
                        vk::PipelineStageFlags::COMPUTE_SHADER,
                        vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                    ),
                );
            }
        })?;
        Ok(result)
    }

    fn pass(
        &mut self,
        layout: vk::DescriptorSetLayout,
        pipeline: usize,
        source: vk::ImageView,
        output: usize,
        detail: vk::ImageView,
        group: [u32; 2],
        extents: &[vk::Extent2D],
    ) -> Result<()> {
        unsafe {
            let set = self.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(&[layout]),
            )?[0];
            let infos = [source, self.images[output].view, detail].map(|view| {
                vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(vk::ImageLayout::GENERAL)
            });
            let writes: Vec<_> = infos
                .iter()
                .enumerate()
                .map(|(i, info)| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(i as u32)
                        .descriptor_type(if i == 1 {
                            vk::DescriptorType::STORAGE_IMAGE
                        } else {
                            vk::DescriptorType::SAMPLED_IMAGE
                        })
                        .image_info(std::slice::from_ref(info))
                })
                .collect();
            self.device.update_descriptor_sets(&writes, &[]);
            self.passes.push(Pass {
                pipeline,
                set,
                groups: [
                    extents[output].width.div_ceil(group[0]),
                    extents[output].height.div_ceil(group[1]),
                ],
            });
        }
        Ok(())
    }
}

impl Drop for Bloom {
    fn drop(&mut self) {
        unsafe {
            for p in &self.pipelines {
                self.device.destroy_pipeline(*p, None);
            }
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptor_layout, None);
        }
    }
}
impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_descriptor_pool(self.pool, None);
        }
    }
}
