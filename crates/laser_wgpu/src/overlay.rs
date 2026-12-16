//! 轻量面板后端。仅消费 Box 分块的矩形和单色字形，按图元预乘合成。
//! 不支持一般路径、分区与 Mitchell 联合重建，不能替代完整的二维渲染器。
use render2d_gpu::{Frame2d, ReconstructionFilter};
use wgpu::{util::DeviceExt, *};

/// 在线性附件上绘制面板。
pub struct Overlay(RenderPipeline);
impl Overlay {
    /// 创建与附件格式匹配的管线。
    pub fn new(device: &Device, format: TextureFormat) -> Self {
        let shader = device.create_shader_module(include_wgsl!("overlay.wgsl"));
        Self(device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Panel tiles"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        }))
    }
    /// 仅接受包含矩形与单色字形的 Box 帧，调用方须先完成 prepare 并设置全屏视口。
    pub fn draw(&self, device: &Device, pass: &mut RenderPass<'_>, frame: &Frame2d) {
        let extent = frame.extent();
        let scale = frame.scale();
        assert_eq!(frame.filter(), ReconstructionFilter::Box);
        let n = frame.tile_count();
        if n == 0 {
            return;
        }
        let info = [
            extent[0],
            extent[1],
            scale.to_bits(),
            frame.reference_stride(),
            n * 4,
            Frame2d::TILE_SIDE,
            0,
            0,
        ];
        let buffers = [
            frame.instances(),
            frame.outlines(),
            frame.tile_data(),
            bytemuck::cast_slice(&info),
        ];
        let data: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, bytes)| {
                device.create_buffer_init(&util::BufferInitDescriptor {
                    label: Some("Panel data"),
                    contents: if bytes.is_empty() { &[0; 4] } else { bytes },
                    usage: if i == 3 {
                        BufferUsages::UNIFORM
                    } else {
                        BufferUsages::STORAGE
                    },
                })
            })
            .collect();
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Panel"),
            layout: &self.0.get_bind_group_layout(0),
            entries: &std::array::from_fn::<_, 4, _>(|i| BindGroupEntry {
                binding: i as u32,
                resource: data[i].as_entire_binding(),
            }),
        });
        pass.set_pipeline(&self.0);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..6, 0..n);
    }
}
