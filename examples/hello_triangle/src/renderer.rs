use laser_wgpu::upload_buffer;

use laser_window::winit::window::Window;
use wgpu::ErrorFilter::{Internal, OutOfMemory, Validation};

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
    pub context: laser_wgpu::SurfaceContext,
    // 管线依赖呈现格式，几何缓冲区依赖上传的数据。两者都可跨帧复用。
    pipeline: wgpu::RenderPipeline,
    geometry: Geometry,

    // 每次开始渲染通道时读取清屏色，可以逐帧调整。
    clear_color: wgpu::Color,
}

struct Geometry {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
}

impl TriangleRenderer {
    /// 上传三角形顶点和索引，并为窗口创建绘制管线。
    pub async fn new(window: Window, vertices: &[Vertex], indices: &[u32]) -> Result<Self> {
        let context = laser_wgpu::SurfaceContext::new(window).await?;
        let device = &context.device;
        let pipeline = create_render_pipeline(device, context.format()).await?;
        let vertex_buffer = upload_buffer(
            device,
            "triangle vertices",
            wgpu::BufferUsages::VERTEX,
            bytemuck::cast_slice(vertices),
        )
        .await?;
        let index_buffer = upload_buffer(
            device,
            "triangle indices",
            wgpu::BufferUsages::INDEX,
            bytemuck::cast_slice(indices),
        )
        .await?;

        Ok(Self {
            context,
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

    /// 获取交换链纹理并绘制一帧，必要时重新配置表面。
    pub async fn render(&mut self) -> Result<()> {
        if let Some((frame, suboptimal)) = self.context.acquire().await? {
            self.draw_frame(frame).await?;
            if suboptimal {
                self.context.reconfigure().await?;
            }
        }
        Ok(())
    }

    async fn draw_frame(&self, frame: wgpu::SurfaceTexture) -> Result<()> {
        let memory = self.context.device.push_error_scope(OutOfMemory);
        let validation = self.context.device.push_error_scope(Validation);
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder =
            self.context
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

        self.context.queue.submit(Some(encoder.finish()));
        self.context.window().pre_present_notify();
        self.context.queue.present(frame);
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
    let memory = device.push_error_scope(OutOfMemory);
    let internal = device.push_error_scope(Internal);
    let validation = device.push_error_scope(Validation);
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("triangle"),
        source: wgpu::ShaderSource::Wgsl(
            include_str!(concat!(env!("OUT_DIR"), "/triangle.wgsl")).into(),
        ),
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("triangle pipeline"),
        layout: None,

        vertex: wgpu::VertexState {
            module: &shader,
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
            module: &shader,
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    #[ignore = "requires a wgpu adapter"]
    fn wgsl_pipeline_uses_both_entry_points() {
        pollster::block_on(async {
            let instance = wgpu::Instance::default();
            let adapter = instance.request_adapter(&Default::default()).await.unwrap();
            let (device, _) = adapter.request_device(&Default::default()).await.unwrap();
            super::create_render_pipeline(&device, wgpu::TextureFormat::Bgra8UnormSrgb)
                .await
                .unwrap();
        });
    }
}
