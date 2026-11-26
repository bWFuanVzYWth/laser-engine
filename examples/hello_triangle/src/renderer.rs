use std::sync::Arc;

use wgpu::ErrorFilter::{Internal, OutOfMemory, Validation};
use winit::{dpi::PhysicalSize, window::Window};

use crate::error::{Error, Result};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 2],
    pub color: [f32; 4],
}

impl Vertex {
    const ATTRIBUTES: [wgpu::VertexAttribute; 2] = wgpu::vertex_attr_array![
        0 => Float32x2,
        1 => Float32x4
    ];

    fn layout() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBUTES,
        }
    }
}

pub struct TriangleRenderer {
    // 释放队列时会等待已提交的工作完成，因此将队列放在呈现表面及其交换链之前释放。
    queue: wgpu::Queue,
    instance: wgpu::Instance,
    device: wgpu::Device,
    window: Arc<Window>,

    presentation: Presentation,
    // 管线依赖呈现格式，几何缓冲区依赖上传的数据。两者都可跨帧复用。
    pipeline: wgpu::RenderPipeline,
    geometry: Geometry,

    // 每次开始渲染通道时读取清屏色，可以逐帧调整。
    clear_color: wgpu::Color,
}

struct Presentation {
    surface: wgpu::Surface<'static>,
    // 目标呈现尺寸。宽或高为零时暂停呈现，恢复后再配置呈现表面。
    config: wgpu::SurfaceConfiguration,
}

impl Presentation {
    fn has_drawable_area(&self) -> bool {
        self.config.width != 0 && self.config.height != 0
    }
}

struct Geometry {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
}

impl TriangleRenderer {
    pub async fn new(window: Arc<Window>, vertices: &[Vertex], indices: &[u32]) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let surface = instance
            .create_surface(window.clone())
            .map_err(Error::CreateSurface)?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: wgpu::Features::empty(),
                required_limits: if cfg!(target_arch = "wasm32") {
                    wgpu::Limits::downlevel_webgl2_defaults()
                } else {
                    wgpu::Limits::default()
                },
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                label: None,
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
            })
            .await?;

        let size = window.inner_size();

        let mut config = surface
            .get_default_config(&adapter, size.width, size.height)
            .ok_or(Error::UnsupportedSurface)?;
        if let Some(format) = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(|format| format.is_srgb())
        {
            config.format = format;
        }
        if size.width != 0 && size.height != 0 {
            configure_surface(&surface, &device, &config).await?;
        }

        let pipeline = create_render_pipeline(&device, config.format).await?;
        let vertex_buffer = upload_buffer(
            &device,
            &queue,
            "triangle vertices",
            wgpu::BufferUsages::VERTEX,
            bytemuck::cast_slice(vertices),
        )
        .await?;
        let index_buffer = upload_buffer(
            &device,
            &queue,
            "triangle indices",
            wgpu::BufferUsages::INDEX,
            bytemuck::cast_slice(indices),
        )
        .await?;

        Ok(Self {
            queue,
            instance,
            device,
            window,
            presentation: Presentation { surface, config },
            pipeline,
            geometry: Geometry {
                vertex_buffer,
                index_buffer,
            },
            clear_color: wgpu::Color {
                r: 0.04,
                g: 0.04,
                b: 0.04,
                a: 1.0,
            },
        })
    }

    pub fn window(&self) -> &Window {
        self.window.as_ref()
    }

    pub fn request_redraw(&self) {
        if self.presentation.has_drawable_area() {
            self.window.request_redraw();
        }
    }

    // 待办：检查系统缩放。
    pub async fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        let presentation = &mut self.presentation;
        if (size.width, size.height) == (presentation.config.width, presentation.config.height) {
            return Ok(());
        }

        let config = wgpu::SurfaceConfiguration {
            width: size.width,
            height: size.height,
            ..presentation.config.clone()
        };
        if size.width != 0 && size.height != 0 {
            configure_surface(&presentation.surface, &self.device, &config).await?;
        }
        presentation.config = config;
        Ok(())
    }

    pub async fn render(&mut self) -> Result<()> {
        if !self.presentation.has_drawable_area() {
            return Ok(());
        }

        let texture = acquire_surface_texture(&self.presentation.surface, &self.device).await?;
        match texture {
            wgpu::CurrentSurfaceTexture::Success(frame) => return self.draw_frame(frame).await,
            // 当前帧仍可呈现，绘制完成后再重新配置。
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => self.draw_frame(frame).await?,
            wgpu::CurrentSurfaceTexture::Outdated => {}
            wgpu::CurrentSurfaceTexture::Lost => {
                self.presentation.surface = self
                    .instance
                    .create_surface(self.window.clone())
                    .map_err(Error::RecreateSurface)?;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err(Error::SurfaceTextureValidation),
        }
        configure_surface(
            &self.presentation.surface,
            &self.device,
            &self.presentation.config,
        )
        .await
    }

    async fn draw_frame(&self, frame: wgpu::SurfaceTexture) -> Result<()> {
        let memory = self.device.push_error_scope(OutOfMemory);
        let validation = self.device.push_error_scope(Validation);
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("triangle encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("triangle pass"),

                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],

                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, self.geometry.vertex_buffer.slice(..));
            let indices = &self.geometry.index_buffer;
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);

            let index_count = (indices.size() / size_of::<u32>() as u64) as u32;
            pass.draw_indexed(0..index_count, 0, 0..1);
        }

        self.queue.submit(Some(encoder.finish()));
        self.window.pre_present_notify();
        self.queue.present(frame);
        let validation = validation.pop();
        let memory = memory.pop();
        match memory.await.or(validation.await) {
            Some(source) => Err(Error::RenderFrame(source)),
            None => Ok(()),
        }
    }
}

async fn create_render_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline> {
    let vertex_source = spirv_source(
        "顶点着色器",
        include_bytes!(concat!(env!("OUT_DIR"), "/triangle.vert.spv")),
    )?;
    let fragment_source = spirv_source(
        "片元着色器",
        include_bytes!(concat!(env!("OUT_DIR"), "/triangle.frag.spv")),
    )?;

    let memory = device.push_error_scope(OutOfMemory);
    let internal = device.push_error_scope(Internal);
    let validation = device.push_error_scope(Validation);
    let vertex_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("triangle vertex"),
        source: vertex_source,
    });
    let fragment_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("triangle fragment"),
        source: fragment_source,
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("triangle pipeline"),
        layout: None,

        vertex: wgpu::VertexState {
            module: &vertex_shader,
            entry_point: Some("vertex_main"),
            compilation_options: Default::default(),
            buffers: &[Some(Vertex::layout())],
        },

        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },

        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),

        fragment: Some(wgpu::FragmentState {
            module: &fragment_shader,
            entry_point: Some("fragment_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),

        multiview_mask: None,
        cache: None,
    });
    let validation = validation.pop();
    let internal = internal.pop();
    let memory = memory.pop();
    match memory.await.or(internal.await).or(validation.await) {
        Some(source) => Err(Error::CreatePipeline(source)),
        None => Ok(pipeline),
    }
}

async fn acquire_surface_texture(
    surface: &wgpu::Surface<'_>,
    device: &wgpu::Device,
) -> Result<wgpu::CurrentSurfaceTexture> {
    let memory = device.push_error_scope(OutOfMemory);
    let validation = device.push_error_scope(Validation);
    let texture = surface.get_current_texture();
    let validation = validation.pop();
    let memory = memory.pop();
    match memory.await.or(validation.await) {
        Some(source) => Err(Error::AcquireSurfaceTexture(source)),
        None => Ok(texture),
    }
}

async fn configure_surface(
    surface: &wgpu::Surface<'_>,
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
) -> Result<()> {
    let memory = device.push_error_scope(OutOfMemory);
    let validation = device.push_error_scope(Validation);
    surface.configure(device, config);
    let validation = validation.pop();
    let memory = memory.pop();
    match memory.await.or(validation.await) {
        Some(source) => Err(Error::ConfigureSurface {
            width: config.width,
            height: config.height,
            source,
        }),
        None => Ok(()),
    }
}

fn spirv_source(stage: &'static str, bytes: &'static [u8]) -> Result<wgpu::ShaderSource<'static>> {
    let (words, remainder) = bytes.as_chunks::<4>();
    let has_magic = matches!(words.first(), Some([3, 2, 0x23, 7] | [7, 0x23, 2, 3]));
    if words.len() < 5 || !remainder.is_empty() || !has_magic {
        return Err(Error::InvalidShaderBinary {
            stage,
            byte_len: bytes.len(),
        });
    }
    Ok(wgpu::util::make_spirv(bytes))
}

async fn upload_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    usage: wgpu::BufferUsages,
    data: &[u8],
) -> Result<wgpu::Buffer> {
    let memory = device.push_error_scope(OutOfMemory);
    let validation = device.push_error_scope(Validation);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: data.len() as wgpu::BufferAddress,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !data.is_empty() {
        queue.write_buffer(&buffer, 0, data);
    }
    let validation = validation.pop();
    let memory = memory.pop();
    match memory.await.or(validation.await) {
        Some(source) => Err(Error::CreateGeometryBuffers(source)),
        None => Ok(buffer),
    }
}
