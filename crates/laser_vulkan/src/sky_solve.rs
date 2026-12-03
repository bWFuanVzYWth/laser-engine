//! 同一 Vulkan 队列上的 Earth 多重散射初始化，完整保存 40 层四维源项。
//! 每轮读取上一场并写入下一场；临时资源由提交持有，fence 完成后释放。
use crate::{
    Error, Result,
    gpu::{Buffer, Gpu, Image, image_barrier},
    sky::Bindings,
};
use ash::vk;

type Kind = vk::DescriptorType;
fn kind(slot: u32) -> Kind {
    match slot {
        0 => Kind::UNIFORM_BUFFER,
        1 | 7 | 16 | 17 => Kind::STORAGE_BUFFER,
        6 => Kind::SAMPLER,
        8..=11 | 19 => Kind::STORAGE_IMAGE,
        _ => Kind::SAMPLED_IMAGE,
    }
}
fn field(gpu: &Gpu, width: u32, height: u32, half: bool) -> Result<Image> {
    Image::new(
        gpu,
        vk::Extent2D { width, height },
        if half {
            vk::Format::R16G16B16A16_SFLOAT
        } else {
            vk::Format::R32G32B32A32_SFLOAT
        },
        vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::STORAGE
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST,
    )
}
fn bank(gpu: &Gpu, w: &[u32; 100]) -> Result<Vec<Image>> {
    Ok(vec![
        Image::new_volume(
            gpu,
            vk::Extent3D {
                width: w[49],
                height: atmosphere::SOURCE_SUN_COLUMNS * w[50],
                depth: w[13].div_ceil(atmosphere::SOURCE_SUN_COLUMNS) * w[12],
            },
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::TRANSFER_DST,
        )?,
        field(gpu, w[13], w[12], false)?,
        field(gpu, w[13], 1, false)?,
        field(gpu, w[13] * 5, 1, false)?,
    ])
}
fn barrier(gpu: &Gpu, cmd: vk::CommandBuffer) {
    unsafe {
        gpu.device.cmd_pipeline_barrier(
            cmd,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                .dst_access_mask(vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE)],
            &[],
            &[],
        );
    }
}
fn bind(
    pipelines: &[Bindings],
    stage: usize,
    uniform: &Buffer,
    medium: &Buffer,
    tau: &Image,
    previous: &[Image],
    target: &[Image],
    scratch: &[Buffer; 3],
) -> Result<(usize, vk::DescriptorSet)> {
    let shader = &atmosphere::SOLVE_STAGES[stage];
    let b = &pipelines[stage];
    let set = b.allocate_set()?;
    for (i, &slot) in shader.resources.iter().enumerate() {
        match slot {
            0 => b.buffer_set(set, i, uniform),
            1 => b.buffer_set(set, i, medium),
            7 => b.buffer_set(set, i, &scratch[0]),
            16 => b.buffer_set(set, i, &scratch[1]),
            17 => b.buffer_set(set, i, &scratch[2]),
            6 => b.image_set(
                set,
                i,
                vk::DescriptorImageInfo::default().sampler(b.sampler),
            ),
            _ => {
                let image = match slot {
                    2 | 11 => tau,
                    3 => &previous[0],
                    4 => &target[1],
                    5 => &previous[2],
                    8 => &target[0],
                    9 => &target[1],
                    10 => &target[2],
                    18 => &previous[3],
                    19 => &target[3],
                    _ => unreachable!(),
                };
                // 后续入射读取上一轮的 mean；源项归一化读取本轮的 mean。
                let image = if slot == 4 && stage == 3 {
                    &previous[1]
                } else {
                    image
                };
                b.image_set(
                    set,
                    i,
                    vk::DescriptorImageInfo::default()
                        .image_view(image.view)
                        .image_layout(vk::ImageLayout::GENERAL),
                );
            }
        }
    }
    Ok((stage, set))
}
fn dispatch(
    gpu: &Gpu,
    cmd: vk::CommandBuffer,
    b: &Bindings,
    set: vk::DescriptorSet,
    groups: [u32; 3],
) {
    barrier(gpu, cmd);
    unsafe {
        gpu.device
            .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, b.pipeline);
        gpu.device.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::COMPUTE,
            b.pipeline_layout,
            0,
            &[set],
            &[],
        );
        gpu.device
            .cmd_dispatch(cmd, groups[0], groups[1], groups[2]);
    }
}

pub(crate) fn initialize(gpu: &mut Gpu, medium: &Buffer) -> Result<(Vec<Image>, Buffer)> {
    let format = unsafe {
        gpu.instance
            .get_physical_device_format_properties(gpu.physical, vk::Format::R32G32B32A32_SFLOAT)
    };
    if !format
        .optimal_tiling_features
        .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR)
    {
        return Err(Error::InvalidInput(
            "atmosphere requires RGBA32F linear filtering",
        ));
    }
    let p = atmosphere::Parameters::earth();
    let w = *p.words();
    let tau = field(gpu, w[15], w[14], true)?;
    let banks = [bank(gpu, &w)?, bank(gpu, &w)?];
    let usage = vk::BufferUsageFlags::STORAGE_BUFFER;
    let scratch = [
        Buffer::new(
            gpu,
            4 * u64::from(w[13]) * u64::from(w[48]) * 16,
            usage,
            false,
        )?,
        Buffer::new(
            gpu,
            4 * u64::from(w[13]) * u64::from(w[48]) * 16,
            usage,
            false,
        )?,
        Buffer::new(gpu, 4 * u64::from(w[13]) * 7 * 16, usage, false)?,
    ];
    // 每个入口只创建一次管线与 sampler；各批次独占 descriptor set 和常量缓冲。
    let mut pipelines = Vec::new();
    let capacity = 1 + 8 * w[12].div_ceil(4);
    for shader in &atmosphere::SOLVE_STAGES {
        let kinds: Vec<_> = shader.resources.iter().map(|&s| kind(s)).collect();
        pipelines.push(Bindings::create(
            gpu,
            &kinds,
            shader.spirv,
            shader.entry,
            capacity,
        )?);
    }
    let mut uniforms = Vec::new();
    let mut passes = Vec::new();
    let initial = Buffer::upload(
        gpu,
        bytemuck::cast_slice(&w),
        vk::BufferUsageFlags::UNIFORM_BUFFER,
    )?;
    passes.push((
        bind(
            &pipelines, 0, &initial, medium, &tau, &banks[0], &banks[0], &scratch,
        )?,
        [w[15].div_ceil(8), w[14].div_ceil(8), 1],
    ));
    passes.push((
        bind(
            &pipelines, 6, &initial, medium, &tau, &banks[0], &banks[0], &scratch,
        )?,
        [w[13].div_ceil(64), 1, 1],
    ));
    uniforms.push(initial);
    let mut current = 0;
    for iteration in 1..=8 {
        let next = 1 - current;
        for first in (0..w[12]).step_by(4) {
            let mut params = w;
            params[51] = iteration;
            params[96..100].copy_from_slice(&[first, 4.min(w[12] - first), 0, 0]);
            let uniform = Buffer::upload(
                gpu,
                bytemuck::cast_slice(&params),
                vk::BufferUsageFlags::UNIFORM_BUFFER,
            )?;
            let states = params[97] * w[13];
            for (stage, groups) in [
                (1, [w[48].div_ceil(64), states, 1]),
                (
                    if iteration == 1 { 2 } else { 3 },
                    [w[48].div_ceil(64), states, 1],
                ),
                (4, [states.div_ceil(64), 1, 1]),
                (
                    5,
                    [
                        (w[13] * w[49]).div_ceil(8),
                        (params[97] * w[50]).div_ceil(8),
                        1,
                    ],
                ),
                (7, [w[13].div_ceil(64), 1, 1]),
            ] {
                passes.push((
                    bind(
                        &pipelines,
                        stage,
                        &uniform,
                        medium,
                        &tau,
                        &banks[current],
                        &banks[next],
                        &scratch,
                    )?,
                    groups,
                ));
            }
            uniforms.push(uniform);
        }
        current = next;
    }
    let readback = Buffer::new(
        gpu,
        u64::from(w[14]) * u64::from(w[15]) * 8,
        vk::BufferUsageFlags::TRANSFER_DST,
        true,
    )?;
    gpu.record(|gpu, cmd| unsafe {
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        for image in std::iter::once(&tau).chain(banks.iter().flatten()) {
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
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_WRITE,
                ),
            );
            gpu.device.cmd_clear_color_image(
                cmd,
                image.raw,
                vk::ImageLayout::GENERAL,
                &vk::ClearColorValue { float32: [0.; 4] },
                &[range],
            );
        }
        for ((stage, set), groups) in &passes {
            dispatch(gpu, cmd, &pipelines[*stage], *set, *groups);
        }
        image_barrier(
            gpu,
            cmd,
            tau.raw,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
            (
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::AccessFlags::SHADER_WRITE,
            ),
            (
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::TRANSFER_READ,
            ),
        );
        gpu.device.cmd_copy_image_to_buffer(
            cmd,
            tau.raw,
            vk::ImageLayout::GENERAL,
            readback.raw,
            &[vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width: w[15],
                    height: w[14],
                    depth: 1,
                })],
        );
        barrier(gpu, cmd);
    })?;
    let [final_bank, extra] = banks;
    gpu.retire((pipelines, uniforms, scratch, extra));
    let mut fields = vec![tau];
    fields.extend(final_bank);
    Ok((fields, readback))
}
