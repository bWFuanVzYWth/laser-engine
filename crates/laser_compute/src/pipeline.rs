use crate::{Context, Error, Image};
/// Slang 构建产物及其入口名。
#[derive(Clone, Copy)]
pub struct Shader<'a> {
    pub spirv: &'a [u8],
    pub entry: &'a std::ffi::CStr,
}
/// 资源按着色器绑定号从零开始排列。
pub enum Binding<'a> {
    SampledImage(&'a Image),
    StorageImage(&'a Image),
    StorageBuffer(&'a wgpu::Buffer),
    WritableBuffer(&'a wgpu::Buffer),
}
/// 一组匹配的描述符和布局。管线之间可以共享同一绑定组。
pub struct Bindings {
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
}
impl Bindings {
    /// 由实际资源的访问类型构建描述符；设备检查纹理格式、用途和缓冲上限。
    pub fn new(ctx: &Context, items: &[Binding<'_>]) -> Result<Self, Error> {
        let entries: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                count: None,
                ty: match b {
                    Binding::SampledImage(_) => wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    Binding::StorageImage(image) => wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::ReadWrite,
                        format: image.texture().format(),
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    Binding::StorageBuffer(_) | Binding::WritableBuffer(_) => {
                        wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage {
                                read_only: matches!(b, Binding::StorageBuffer(_)),
                            },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        }
                    }
                },
            })
            .collect();
        let resources: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: match b {
                    Binding::SampledImage(image) | Binding::StorageImage(image) => {
                        wgpu::BindingResource::TextureView(&image.view)
                    }
                    Binding::StorageBuffer(buffer) | Binding::WritableBuffer(buffer) => {
                        buffer.as_entire_binding()
                    }
                },
            })
            .collect();
        ctx.checked(|| {
            let layout = ctx
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: None,
                    entries: &entries,
                });
            let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &resources,
            });
            Self { layout, group }
        })
    }
}
/// 与一组绑定布局兼容的计算管线。
pub struct ComputePipeline(wgpu::ComputePipeline);
impl ComputePipeline {
    /// 准备给定 SPIR-V 入口及其资源布局。
    /// # Safety
    /// 调用方保证 SPIR-V 适用于当前 Vulkan 设备。管线的所有绑定、派发尺寸和索引须满足该入口的内存契约。
    pub unsafe fn new(
        ctx: &Context,
        bindings: &Bindings,
        shader: Shader<'_>,
    ) -> Result<Self, Error> {
        if ctx.device.adapter_info().backend != wgpu::Backend::Vulkan
            || !ctx.device.features().contains(Context::FEATURES)
        {
            return Err(Error::Unsupported(
                "bloom pipelines require Vulkan, passthrough SPIR-V and read/write storage textures",
            ));
        }
        let entry = shader
            .entry
            .to_str()
            .map_err(|_| Error::InvalidArgument("invalid shader entry"))?;
        ctx.checked(|| {
            // SAFETY: 调用者维护 SPIR-V 与绑定契约；此处已检查设备支持原生 Vulkan 模块。
            let module = unsafe {
                ctx.device.create_shader_module_passthrough(
                    wgpu::ShaderModuleDescriptorPassthrough {
                        label: Some(entry),
                        entry_points: vec![wgpu::PassthroughShaderEntryPoint {
                            name: entry.into(),
                            workgroup_size: (1, 1, 1),
                        }]
                        .into(),
                        spirv: Some(wgpu::util::make_spirv_raw(shader.spirv)),
                        ..Default::default()
                    },
                )
            };
            let layout = ctx
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: &[Some(&bindings.layout)],
                    immediate_size: 0,
                });
            Self(
                ctx.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(entry),
                        layout: Some(&layout),
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    }),
            )
        })
    }
    /// 准备一次固定尺寸的派发。绑定与管线随派发记录保活。
    pub fn bind(&self, bindings: &Bindings, groups: [u32; 3]) -> Dispatch {
        Dispatch {
            pipeline: self.0.clone(),
            group: bindings.group.clone(),
            groups,
        }
    }
}
/// 可反复追加到同设备编码器的计算派发。
pub struct Dispatch {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    groups: [u32; 3],
}
impl Dispatch {
    /// 在当前计算 pass 追加一次派发，资源顺序由 wgpu 跟踪。
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(self.groups[0], self.groups[1], self.groups[2]);
    }
}
/// 已准备的后处理视图，持有输出和所有派发，输入纹理可在相邻帧间更新。
pub struct ImagePasses {
    output: Image,
    passes: Vec<Dispatch>,
}
impl ImagePasses {
    /// 接管输出与按执行顺序排列的阶段。
    pub fn new(output: Image, passes: Vec<Dispatch>) -> Self {
        Self { output, passes }
    }
    /// 借用输出，内容在提交后更新。
    pub fn output(&self) -> &Image {
        &self.output
    }
    /// 每帧计算派发数。
    pub fn dispatch_count(&self) -> usize {
        self.passes.len()
    }
    /// 将所有阶段追加到渲染宿主的命令编码器。
    pub fn record_into(&self, encoder: &mut wgpu::CommandEncoder) {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        for dispatch in &self.passes {
            dispatch.record(&mut pass);
        }
    }
}
