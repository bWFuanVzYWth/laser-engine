//! 中间附件和 UI 都使用以参考白为 1 的线性 sRGB。
use crate::{
    distribution::DistributionResources, gpu::*, layout::Layout, model::Model,
    tone_curve::ToneCurveResources,
};
use anyhow::Result;
use laser_wgpu::overlay::Overlay;
use render2d::{DrawList, Rect, text::TextSystem};
use render2d_gpu::{Frame2d, ReconstructionFilter};
use wgpu::{util::DeviceExt, *};
const LINEAR: TextureFormat = TextureFormat::Rgba16Float;

pub struct Renderer {
    overlay: Overlay,
    frame: Frame2d,
    pub text: TextSystem,
    pub draw: DrawList,
    distribution: DistributionResources,
    curve: ToneCurveResources,
    pub thumbs: Vec<(usize, Option<TextureView>)>,
    thumbnail: RenderPipeline,
    image: RenderPipeline,
    output: RenderPipeline,
    format: TextureFormat,
    target: TextureView,
    size: [u32; 2],
}
fn attachment(d: &Device, [width, height]: [u32; 2]) -> TextureView {
    d.create_texture(&TextureDescriptor {
        label: Some("Linear display"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: LINEAR,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
    .create_view(&Default::default())
}
fn viewport(p: &mut RenderPass, r: Rect, s: f32, [w, h]: [u32; 2]) -> [f32; 2] {
    let x = (r.x * s).round().clamp(0., w as f32 - 1.);
    let y = (r.y * s).round().clamp(0., h as f32 - 1.);
    let a = (r.right() * s).round().clamp(x + 1., w as f32) - x;
    let b = (r.bottom() * s).round().clamp(y + 1., h as f32) - y;
    p.set_viewport(x, y, a, b, 0., 1.);
    p.set_scissor_rect(x as u32, y as u32, a as u32, b as u32);
    [a, b]
}
fn pass<'a>(e: &'a mut CommandEncoder, view: &TextureView) -> RenderPass<'a> {
    e.begin_render_pass(&RenderPassDescriptor {
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Color::BLACK),
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
impl Renderer {
    /// 创建线性合成器、字体系统及分析管线。
    pub fn new(d: &Device, g: &DrtGpu, format: TextureFormat, size: [u32; 2]) -> Result<Self> {
        let module = d.create_shader_module(include_wgsl!("../shaders/view.wgsl"));
        let pipeline = |name, format: TextureFormat| {
            d.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(name),
                layout: None,
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(name),
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let mut frame = Frame2d::default();
        frame.set_filter(ReconstructionFilter::Box);
        frame.set_cache_enabled(true);
        Ok(Self {
            overlay: Overlay::new(d, LINEAR),
            frame,
            draw: DrawList::new(),
            text: TextSystem::new(
                [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
                Default::default(),
            )?,
            distribution: DistributionResources::new(d, LINEAR, g.views().0, g.width(), g.height()),
            curve: ToneCurveResources::new(d, LINEAR, g.curve_view()),
            thumbs: vec![],
            thumbnail: pipeline("thumbnail", LINEAR),
            image: pipeline("image", LINEAR),
            output: pipeline("present", format),
            format,
            size,
            target: attachment(d, size),
        })
    }
    /// 上传当前可见的浏览缩略图，失败项保留空槽。
    pub fn upload(&mut self, st: &RenderState, id: usize, image: Option<image::RgbaImage>) {
        let view = image.map(|im| {
            let tex = st.device.create_texture_with_data(
                &st.queue,
                &TextureDescriptor {
                    label: Some("Filmstrip"),
                    size: Extent3d {
                        width: im.width(),
                        height: im.height(),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Rgba8UnormSrgb,
                    usage: TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                util::TextureDataOrder::default(),
                im.as_raw(),
            );
            tex.create_view(&Default::default())
        });
        self.thumbs.push((id, view));
    }
    /// 切换主图后重绑分析资源。
    pub fn source_changed(&mut self, d: &Device, g: &DrtGpu) {
        self.distribution
            .set_image(d, g.views().0, g.width(), g.height());
    }
    /// 在统一线性附件中合成并提交，不负责交换链呈现。
    pub fn render(
        &mut self,
        state: &RenderState,
        m: &Model,
        l: &Layout,
        output: &TextureView,
    ) -> Result<()> {
        let d = &state.device;
        let q = &state.queue;
        let g = &m.gpu;
        let s = l.scale;
        let size = l.size;
        if self.size != size {
            self.size = size;
            self.target = attachment(d, size);
        }
        anyhow::ensure!(
            self.draw.segments().is_empty() && self.draw.shapes().iter().all(|s| s.basis.is_none()),
            "unsupported panel geometry"
        );
        self.frame.prepare(&self.draw, &mut self.text, size, s)?;
        let r = l.image;
        let v = l.viewport;
        let gain = if cfg!(target_os = "windows") && m.display.hdr_surface {
            m.display.sdr_white_nits.filter(|v| *v > 0.).unwrap_or(80.) / 80.
        } else {
            1.
        };
        let manual = !self.format.is_srgb() && self.format != LINEAR;
        let data = [
            r.x * s,
            r.y * s,
            r.width * s,
            r.height * s,
            v.x * s,
            v.y * s,
            v.right() * s,
            v.bottom() * s,
            l.split * s,
            gain,
            if manual { 1. } else { 0. },
            0.,
        ];
        let uniform = d.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("Display transform"),
            contents: bytemuck::cast_slice(&data),
            usage: BufferUsages::UNIFORM,
        });
        let mut encoder = d.create_command_encoder(&Default::default());
        {
            let mut p = pass(&mut encoder, &self.target);
            let (a, b) = g.views();
            let bg = d.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &self.image.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(a),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(b),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: uniform.as_entire_binding(),
                    },
                ],
            });
            p.set_pipeline(&self.image);
            p.set_bind_group(0, &bg, &[]);
            p.draw(0..3, 0..1);
            if let Some((curve, cloud)) = l.plots {
                let peak = g.active_output_headroom();
                viewport(&mut p, curve, s, size);
                self.curve.draw(q, &mut p, peak);
                let dims = viewport(&mut p, cloud, s, size);
                self.distribution
                    .draw(q, &mut p, m.rotation, m.space, peak, dims);
                viewport(&mut p, l.screen, s, size);
            }
            for &(id, slot) in &l.thumbs {
                let Some((_, Some(view))) = self.thumbs.iter().find(|(i, _)| *i == id) else {
                    continue;
                };
                let tex = view.texture();
                let z = (slot.width / tex.width() as f32).min(slot.height / tex.height() as f32);
                let w = z * tex.width() as f32;
                let h = z * tex.height() as f32;
                let rect = Rect::new(
                    slot.x + (slot.width - w) * 0.5,
                    slot.y + (slot.height - h) * 0.5,
                    w,
                    h,
                );
                viewport(&mut p, rect, s, size);
                let mut data = [0f32; 12];
                data[..4].copy_from_slice(&[rect.x * s, rect.y * s, w * s, h * s]);
                let buf = d.create_buffer_init(&util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(&data),
                    usage: BufferUsages::UNIFORM,
                });
                let group = d.create_bind_group(&BindGroupDescriptor {
                    label: None,
                    layout: &self.thumbnail.get_bind_group_layout(0),
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::TextureView(view),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: buf.as_entire_binding(),
                        },
                    ],
                });
                p.set_pipeline(&self.thumbnail);
                p.set_bind_group(0, &group, &[]);
                p.draw(0..3, 0..1);
            }
            if !l.thumbs.is_empty() {
                viewport(&mut p, l.screen, s, size);
            }
            self.overlay.draw(d, &mut p, &self.frame);
        }
        {
            let mut p = pass(&mut encoder, output);
            let bg = d.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &self.output.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&self.target),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: uniform.as_entire_binding(),
                    },
                ],
            });
            p.set_pipeline(&self.output);
            p.set_bind_group(0, &bg, &[]);
            p.draw(0..3, 0..1);
        }
        q.submit([encoder.finish()]);
        Ok(())
    }
}
