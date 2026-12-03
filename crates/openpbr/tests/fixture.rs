//! GPU 验证和基准共享原版输入/输出 ABI，使用同一 Slang 入口和真实能量表。
use openpbr::{GpuEnergy, Material, Medium};
use wgpu::util::DeviceExt;
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Output = [[f32; 4]; 5];
#[derive(Clone, Debug)]
pub(super) struct Case {
    pub(super) material: Material,
    pub(super) view: [f32; 4],
    pub(super) u: [f32; 4],
    pub(super) incident: Medium,
    pub(super) transmitted: Medium,
}

impl Case {
    pub(super) fn words(&self) -> impl Iterator<Item = u32> + use<> {
        self.material.to_words().into_iter().chain(
            [
                self.view,
                self.u,
                self.incident.to_array(),
                self.transmitted.to_array(),
            ]
            .into_iter()
            .flatten()
            .map(f32::to_bits),
        )
    }
}

pub struct Kernel {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bindings: wgpu::BindGroup,
    output: wgpu::Buffer,
    groups: u32,
}
impl Kernel {
    pub fn new(cases: &[Case], timed: bool) -> Result<Self> {
        Self::from_shader(
            cases,
            timed,
            include_bytes!(concat!(env!("OUT_DIR"), "/production.spv")),
        )
    }
    pub fn from_shader(cases: &[Case], timed: bool, shader_bytes: &[u8]) -> Result<Self> {
        Self::from_shader_resources(cases, timed, shader_bytes, false)
    }
    #[allow(dead_code)]
    pub fn spectral(cases: &[Case]) -> Result<Self> {
        Self::from_shader_resources(
            cases,
            false,
            include_bytes!(concat!(env!("OUT_DIR"), "/spectral.spv")),
            true,
        )
    }
    fn from_shader_resources(
        cases: &[Case],
        timed: bool,
        shader_bytes: &[u8],
        spectral: bool,
    ) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
        if timed {
            eprintln!("GPU: {}", adapter.get_info().name);
        }
        let features = wgpu::Features::PASSTHROUGH_SHADERS
            | if spectral {
                wgpu::Features::FLOAT32_FILTERABLE
            } else {
                wgpu::Features::empty()
            }
            | if timed {
                wgpu::Features::TIMESTAMP_QUERY
            } else {
                wgpu::Features::empty()
            };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                ..Default::default()
            }))?;
        let words: Vec<u32> = cases.iter().flat_map(Case::words).collect();
        let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&words),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (cases.len() * size_of::<Output>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let energy = GpuEnergy::new(&device, &queue)?;
        let spectrum = spectral
            .then(|| color::GpuRgbSpectrum::new(&device, &queue))
            .transpose()?;
        // 模块由本 crate 构建；光谱入口增加系数、D65 与 sampler 三个描述符。
        let shader = unsafe {
            device.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough {
                entry_points: vec![wgpu::PassthroughShaderEntryPoint {
                    name: "main".into(),
                    workgroup_size: (64, 1, 1),
                }]
                .into(),
                spirv: Some(wgpu::util::make_spirv_raw(shader_bytes)),
                ..Default::default()
            })
        };
        let mut entries = vec![
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D3,
                multisampled: false,
            },
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ];
        if spectral {
            entries.extend([
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ]);
        }
        let layout_entries = entries
            .into_iter()
            .enumerate()
            .map(|(i, ty)| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty,
                count: None,
            })
            .collect::<Vec<_>>();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &layout_entries,
        });
        let mut resources = vec![
            input.as_entire_binding(),
            output.as_entire_binding(),
            wgpu::BindingResource::TextureView(energy.view()),
            wgpu::BindingResource::Sampler(energy.sampler()),
        ];
        if let Some(spectrum) = &spectrum {
            resources.extend([
                wgpu::BindingResource::TextureView(spectrum.coefficients_view()),
                wgpu::BindingResource::TextureView(spectrum.d65_view()),
                wgpu::BindingResource::Sampler(spectrum.sampler()),
            ]);
        }
        let binding_entries = resources
            .into_iter()
            .enumerate()
            .map(|(i, resource)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource,
            })
            .collect::<Vec<_>>();
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &binding_entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self {
            device,
            queue,
            pipeline,
            bindings,
            output,
            groups: (cases.len() as u32).div_ceil(64),
        })
    }
    fn dispatch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        stamp: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: None,
            timestamp_writes: stamp,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        pass.dispatch_workgroups(self.groups, 1, 1);
    }
    fn read<T: bytemuck::Pod>(
        &self,
        mut encoder: wgpu::CommandEncoder,
        source: &wgpu::Buffer,
    ) -> Result<Vec<T>> {
        let dst = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: source.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(source, 0, &dst, 0, source.size());
        self.queue.submit([encoder.finish()]);
        let (send, recv) = std::sync::mpsc::channel();
        dst.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = send.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        recv.recv()??;
        Ok(bytemuck::cast_slice(&dst.slice(..).get_mapped_range()?).to_vec())
    }
    pub fn run(&self) -> Result<Vec<Output>> {
        let mut e = self.device.create_command_encoder(&Default::default());
        self.dispatch(&mut e, None);
        let rows = self.read::<Output>(e, &self.output)?;
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row[2][2].to_bits(), i as u32 + 1);
        }
        Ok(rows)
    }
    #[allow(dead_code)]
    pub fn timings(&self, pairs: u32) -> Result<Vec<f64>> {
        let q = self.device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: pairs * 2,
        });
        let ticks = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(pairs) * 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut e = self.device.create_command_encoder(&Default::default());
        for i in 0..pairs {
            self.dispatch(
                &mut e,
                Some(wgpu::ComputePassTimestampWrites {
                    query_set: &q,
                    beginning_of_pass_write_index: Some(2 * i),
                    end_of_pass_write_index: Some(2 * i + 1),
                }),
            );
        }
        e.resolve_query_set(&q, 0..2 * pairs, &ticks, 0);
        Ok(self
            .read::<u64>(e, &ticks)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| (v[1] - v[0]) as f64 * f64::from(self.queue.get_timestamp_period()))
            .collect())
    }
}
