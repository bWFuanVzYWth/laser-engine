use bytemuck::{Pod, Zeroable};

use wgpu::util::DeviceExt;

pub const SAMPLE_COUNT: u32 = 512;
pub const INPUT_MIN_EV: f32 = -12.0;
pub const INPUT_MAX_EV: f32 = 12.0;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PlotParameters {
    sample_count: u32,
    output_peak: f32,
    input_min: f32,
    input_max: f32,
}

pub struct ToneCurveResources {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
}

impl ToneCurveResources {
    /// 创建独立于图像尺寸的灰轴绘制管线。
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        curve_view: &wgpu::TextureView,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("neutral-axis tone-curve shader"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../shaders/analysis/tone_curve.wgsl").into(),
            ),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("neutral-axis tone-curve bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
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
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<PlotParameters>() as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });
        let parameters = PlotParameters {
            sample_count: SAMPLE_COUNT,

            output_peak: 1.0,
            input_min: INPUT_MIN_EV,
            input_max: INPUT_MAX_EV,
        };
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("neutral-axis tone-curve plot parameters"),
            contents: bytemuck::bytes_of(&parameters),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("neutral-axis tone-curve bind group"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(curve_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("neutral-axis tone-curve pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("neutral-axis tone-curve pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind_group,
            uniform,
        }
    }
}

impl ToneCurveResources {
    /// 在调用方指定的视口内绘制分析图。
    pub fn draw(&self, q: &wgpu::Queue, p: &mut wgpu::RenderPass<'_>, peak: f32) {
        q.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&PlotParameters {
                sample_count: SAMPLE_COUNT,
                output_peak: peak,
                input_min: INPUT_MIN_EV,
                input_max: INPUT_MAX_EV,
            }),
        );
        p.set_pipeline(&self.pipeline);
        p.set_bind_group(0, &self.bind_group, &[]);
        p.draw(0..3, 0..1);
    }
}
