use bytemuck::{Pod, Zeroable};

use wgpu::util::DeviceExt;

pub const DEFAULT_YAW: f32 = 0.75;
pub const DEFAULT_PITCH: f32 = -0.35;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Srgb,
    Oklab,
}

impl ColorSpace {
    /// 返回界面显示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::Oklab => "Oklab",
        }
    }

    fn shader_value(self) -> u32 {
        match self {
            Self::Srgb => 0,
            Self::Oklab => 1,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DistributionParameters {
    rotation: [f32; 4],
    image_size: [u32; 2],
    space: u32,
    _padding: u32,
    // Encoded RGB peak, Oklab L peak, then equal-pixel projection scales.
    range_and_fit: [f32; 4],
}

impl DistributionParameters {
    fn new(
        rotation: [f32; 2],
        image_size: [u32; 2],
        space: ColorSpace,
        headroom: f32,
        canvas_size: [f32; 2],
    ) -> Self {
        let headroom = headroom.clamp(1.0, 64.0);
        let encoded_peak = if headroom == 1.0 {
            1.0
        } else {
            1.055 * headroom.powf(1.0 / 2.4) - 0.055
        };
        let width = canvas_size[0].max(1.0);
        let height = canvas_size[1].max(1.0);
        let shortest = width.min(height);
        Self {
            rotation: [rotation[0], rotation[1], 0.0, 0.0],
            image_size,
            space: space.shader_value(),
            _padding: 0,
            range_and_fit: [
                encoded_peak,
                headroom.cbrt(),
                shortest / width,
                shortest / height,
            ],
        }
    }
}

pub struct DistributionResources {
    pipeline: wgpu::RenderPipeline,
    guide_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    width: u32,
    height: u32,
}

impl DistributionResources {
    /// 绑定主图的显示输出，后续换图需重新绑定。
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        output_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("color distribution shader"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../shaders/analysis/color_distribution.wgsl").into(),
            ),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("color distribution bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<
                            DistributionParameters,
                        >() as u64),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("color distribution pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("color distribution pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::PointList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let guide_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sRGB distribution reference pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_guide"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let parameters = DistributionParameters::new(
            [DEFAULT_YAW, DEFAULT_PITCH],
            [width, height],
            ColorSpace::Srgb,
            1.0,
            [1., 1.],
        );
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("color distribution parameters"),
            contents: bytemuck::bytes_of(&parameters),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = create_bind_group(device, &bind_group_layout, output_view, &uniform);
        Self {
            pipeline,
            guide_pipeline,
            bind_group_layout,
            bind_group,
            uniform,
            width,
            height,
        }
    }

    /// 替换输入与绑定，失败时保留之前的图像。
    pub fn set_image(
        &mut self,
        device: &wgpu::Device,
        output_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        self.width = width;
        self.height = height;
        self.bind_group =
            create_bind_group(device, &self.bind_group_layout, output_view, &self.uniform);
    }
}

#[cfg(test)]
#[path = "distribution_validation.rs"]
mod validation;

fn create_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    output_view: &wgpu::TextureView,
    uniform: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("color distribution bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(output_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: uniform.as_entire_binding(),
            },
        ],
    })
}

impl DistributionResources {
    /// 在调用方指定的视口内绘制分析图。
    pub fn draw(
        &self,
        q: &wgpu::Queue,
        p: &mut wgpu::RenderPass<'_>,
        rotation: [f32; 2],
        space: ColorSpace,
        peak: f32,
        size: [f32; 2],
    ) {
        let params =
            DistributionParameters::new(rotation, [self.width, self.height], space, peak, size);
        q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&params));
        p.set_pipeline(&self.pipeline);
        p.set_bind_group(0, &self.bind_group, &[]);
        p.draw(0..self.width * self.height, 0..1);
        if space == ColorSpace::Srgb {
            p.set_pipeline(&self.guide_pipeline);
            p.draw(0..if peak > 1. { 54 } else { 30 }, 0..1);
        }
    }
}
