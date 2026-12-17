mod aces2_data;
mod browser;
mod distribution;
mod drt;
mod gpu;
mod image_io;
mod layout;
mod lpm_data;
mod model;
mod oklab_aces;
mod reference;
mod renderer;
mod tone_curve;
mod window;
use anyhow::{Context, Result, bail, ensure};
use gpu::{DrtKind, RenderState};
use model::{Action, Model};
use renderer::Renderer;
use std::path::{Path, PathBuf};
use winit::dpi::PhysicalSize;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayOutput {
    pub hdr_surface: bool,
    pub detected_headroom: Option<f32>,
    pub max_nits: Option<f32>,
    pub sdr_white_nits: Option<f32>,
}
fn make_surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    size: PhysicalSize<u32>,
) -> Result<(wgpu::SurfaceConfiguration, bool)> {
    let capabilities = surface.get_capabilities(adapter);
    let hdr_supported = capabilities
        .color_spaces(wgpu::TextureFormat::Rgba16Float)
        .contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB_LINEAR);
    let (format, color_space, hdr_surface) = if hdr_supported {
        (
            wgpu::TextureFormat::Rgba16Float,
            wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
            true,
        )
    } else {
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(|f| {
                f.is_srgb()
                    && capabilities
                        .color_spaces(*f)
                        .contains(wgpu::SurfaceColorSpaces::SRGB)
            })
            .or_else(|| capabilities.formats.first().copied())
            .context("the window surface exposes no SDR format")?;
        let color_space = if capabilities
            .color_spaces(format)
            .contains(wgpu::SurfaceColorSpaces::SRGB)
        {
            wgpu::SurfaceColorSpace::Srgb
        } else {
            wgpu::SurfaceColorSpace::Auto
        };
        (format, color_space, false)
    };
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space,
        width: size.width,
        height: size.height,
        present_mode: wgpu::PresentMode::AutoVsync,
        desired_maximum_frame_latency: 2,
        alpha_mode: capabilities
            .alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto),
        view_formats: vec![],
    };
    Ok((config, hdr_surface))
}

fn query_display_output(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
    hdr_surface: bool,
) -> DisplayOutput {
    let hdr = surface.display_hdr_info(adapter);
    let luminance = hdr.luminance;
    DisplayOutput {
        hdr_surface,
        detected_headroom: hdr.tone_map_headroom().filter(|value| *value >= 1.0),
        max_nits: luminance.and_then(|value| value.max_nits),
        sdr_white_nits: luminance.and_then(|value| value.sdr_white_nits),
    }
}

fn nonzero_size(size: PhysicalSize<u32>) -> PhysicalSize<u32> {
    PhysicalSize::new(size.width.max(1), size.height.max(1))
}
#[derive(Default)]
struct Options {
    path: Option<PathBuf>,
    folder: Option<PathBuf>,
    snapshot: Option<PathBuf>,
    frames: Option<u32>,
    drt: Option<DrtKind>,
    compare: Option<DrtKind>,
    analysis: bool,
    anomalies: bool,
    trajectory: bool,
}
fn kind(path: &Path) -> Result<DrtKind> {
    let s = path.to_string_lossy();
    DrtKind::ALL
        .into_iter()
        .find(|k| {
            k.label().eq_ignore_ascii_case(&s)
                || Path::new(k.shader_file())
                    .file_stem()
                    .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&s))
        })
        .context("unknown transform")
}
impl Options {
    fn parse() -> Result<Self> {
        let mut o = Self::default();
        let mut args = std::env::args_os().skip(1);
        while let Some(arg) = args.next() {
            let mut next = || args.next().map(PathBuf::from).context("missing argument");
            match arg.to_str() {
                Some("--analysis") => o.analysis = true,
                Some("--show-anomalies") => o.anomalies = true,
                Some("--trajectory") => o.trajectory = true,
                Some("--folder") => o.folder = Some(next()?),
                Some("--drt") => o.drt = Some(kind(&next()?)?),
                Some("--compare") => o.compare = Some(kind(&next()?)?),
                Some("--snapshot") => o.snapshot = Some(next()?),
                Some("--frames") => {
                    o.frames = Some(next()?.to_string_lossy().parse::<u32>()?.max(1))
                }
                _ => {
                    ensure!(
                        o.path.is_none() && !arg.to_string_lossy().starts_with("--"),
                        "unexpected argument"
                    );
                    o.path = Some(arg.into());
                }
            }
        }
        Ok(o)
    }
    fn model(&self, state: &RenderState, display: DisplayOutput) -> Result<Model> {
        let mut m = Model::new(state, display)?;
        if let Some(dir) = &self.folder {
            m.scan(dir)?;
        }
        if let Some(path) = self.path.as_ref().or(m.files.first()) {
            let index = m.files.iter().position(|p| p == path);
            m.replace(name(path), image_io::load(path)?, index)?;
        } else if self.trajectory {
            m.apply(Action::Trajectory)?;
        }
        m.analysis = self.analysis;
        if let Some(k) = self.drt {
            m.gpu.set_drt(k);
        }
        if let Some(k) = self.compare {
            m.compare = true;
            m.right = k;
            m.gpu.set_comparison_drt(Some(k));
        }
        if self.anomalies {
            m.apply(Action::Anomalies)?;
        }
        Ok(m)
    }
}
fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
}
fn state(
    instance: &wgpu::Instance,
    compatible_surface: Option<&wgpu::Surface<'_>>,
) -> Result<RenderState> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface,
        ..Default::default()
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))?;
    Ok(RenderState {
        adapter,
        device,
        queue,
    })
}
fn snapshot(o: &Options, path: &Path) -> Result<()> {
    use wgpu::*;
    let st = state(&instance(), None)?;
    let m = o.model(
        &st,
        DisplayOutput {
            hdr_surface: false,
            detected_headroom: None,
            max_nits: None,
            sdr_white_nits: None,
        },
    )?;
    let [width, height] = [1440u32, 900u32];
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&st.device, &m.gpu, format, [width, height])?;
    let layout = layout::build(&mut renderer, &m, [width, height], 1., None);
    for &(id, _) in &layout.thumbs {
        renderer.upload(&st, id, browser::load_thumbnail(&m.files[id]).ok());
    }
    let rgba = read_frame(&st, &m, &mut renderer, &layout, format)?;
    image::save_buffer(path, &rgba, width, height, image::ColorType::Rgba8)?;
    Ok(())
}
fn main() -> Result<()> {
    let o = Options::parse()?;
    if let Some(path) = &o.snapshot {
        return snapshot(&o, path);
    }
    window::run(o)
}
fn read_frame(
    st: &RenderState,
    m: &Model,
    renderer: &mut Renderer,
    layout: &layout::Layout,
    format: wgpu::TextureFormat,
) -> Result<Vec<u8>> {
    use wgpu::*;
    let d = &st.device;
    let [width, height] = layout.size;
    let row = width
        * format
            .block_copy_size(None)
            .context("unsupported snapshot format")?;
    let stride = row.next_multiple_of(256);
    let size = Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let tex = d.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    renderer.render(st, m, layout, &tex.create_view(&Default::default()))?;
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: (stride * height) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut e = d.create_command_encoder(&Default::default());
    e.copy_texture_to_buffer(
        tex.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &read,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    st.queue.submit([e.finish()]);
    let slice = read.slice(..);
    slice.map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely())?;
    let bytes = slice.get_mapped_range()?;
    let rgba: Vec<u8> = bytes
        .chunks_exact(stride as usize)
        .flat_map(|r| r[..row as usize].iter().copied())
        .collect();
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use render2d::{Point, Rect};
    use ui::desk::Hit;
    use wgpu::TextureFormat::*;
    #[test]
    #[ignore = "requires a GPU"]
    fn output_transfer_and_layout() -> Result<()> {
        let st = state(&instance(), None)?;
        let mut m = Options::default().model(
            &st,
            DisplayOutput {
                hdr_surface: false,
                detected_headroom: None,
                max_nits: None,
                sdr_white_nits: None,
            },
        )?;
        m.gpu.set_drt(DrtKind::None);
        m.replace(
            "BW".into(),
            image_io::LinearImage {
                width: 2,
                height: 2,
                rgba: [0., 0., 0., 1., 1., 1., 1., 1.].repeat(2),
            },
            None,
        )?;
        let size = [1000, 620];
        for format in [Rgba8UnormSrgb, Rgba8Unorm, Rgba16Float] {
            let mut r = Renderer::new(&st.device, &m.gpu, format, size)?;
            let mut l = layout::build(&mut r, &m, size, 1., None);
            l.image = Rect::new(345., 300., 1., 1.);
            let pixels = read_frame(&st, &m, &mut r, &l, format)?;
            // 同时验证界面底色、叠放的彩色标记和字形。仅验证图像区无法发现整层透明。
            if format == Rgba8UnormSrgb {
                let rgb = |x: usize, y: usize| {
                    let i = (y * size[0] as usize + x) * 4;
                    [pixels[i], pixels[i + 1], pixels[i + 2]]
                };
                for (x, expected) in [(5, [30u8; 3]), (28, [132, 211, 196])] {
                    let actual = rgb(x, 28);
                    assert!(
                        actual
                            .into_iter()
                            .zip(expected)
                            .all(|(a, b)| a.abs_diff(b) <= 1),
                        "toolbar pixel {x}: {actual:?}"
                    );
                }
                assert!(
                    (16..38).any(|y| (51..170).any(|x| rgb(x, y)[0] > 180)),
                    "missing title"
                );
            }
            let i = 300 * 1000 + 345;
            if format == Rgba16Float {
                let v = half::f16::from_le_bytes([pixels[i * 8], pixels[i * 8 + 1]]).to_f32();
                assert!((v - 0.5).abs() < 0.002, "{v}");
            } else {
                assert!(
                    pixels[i * 4..i * 4 + 3]
                        .iter()
                        .all(|v| v.abs_diff(188) <= 1)
                );
                assert_eq!(&pixels[(i + 1) * 4..(i + 1) * 4 + 3], &[23, 23, 23]);
            }
        }
        // 同一包含链在单位缩放走直接积分，非单位缩放走扫描后的物理坐标。
        let mut panel = Renderer::new(&st.device, &m.gpu, Rgba8UnormSrgb, size)?;
        for scale in [1., 1.5] {
            let l = layout::build(&mut panel, &m, size, scale, None);
            panel.draw.clear();
            let mut canvas = panel.draw.canvas(Rect::new(
                0.,
                0.,
                size[0] as f32 / scale,
                size[1] as f32 / scale,
            ));
            canvas.fill_rect(
                Rect::new(2., 2., 60., 40.),
                render2d::Color::linear(1., 0., 0., 1.),
            );
            canvas.fill_rect(
                Rect::new(10., 10., 20., 20.),
                render2d::Color::linear(0., 0., 1., 0.5),
            );
            let pixels = read_frame(&st, &m, &mut panel, &l, Rgba8UnormSrgb)?;
            let at =
                |x: f32| ((20. * scale) as usize * size[0] as usize + (x * scale) as usize) * 4;
            for (x, rgb) in [(28., [188u8, 0, 188]), (32., [255, 0, 0])] {
                let actual = &pixels[at(x)..at(x) + 3];
                assert!(
                    actual.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 1),
                    "scale={scale} x={x} color={actual:?}"
                );
            }
        }
        // 2× 参考白高光经过扩展编码及 FP16 合成后不能被截成 1。
        m.display_changed(DisplayOutput {
            hdr_surface: true,
            detected_headroom: Some(4.),
            sdr_white_nits: Some(160.),
            max_nits: Some(640.),
        });
        m.replace(
            "HDR".into(),
            image_io::LinearImage {
                width: 2,
                height: 2,
                rgba: [2., 2., 2., 1.].repeat(4),
            },
            None,
        )?;
        let mut hdr = Renderer::new(&st.device, &m.gpu, Rgba16Float, size)?;
        let l = layout::build(&mut hdr, &m, size, 1., None);
        let pixels = read_frame(&st, &m, &mut hdr, &l, Rgba16Float)?;
        let i = (300 * 1000 + 345) * 8;
        let v = half::f16::from_le_bytes([pixels[i], pixels[i + 1]]).to_f32();
        let target = if cfg!(target_os = "windows") { 4. } else { 2. };
        assert!((v - target).abs() < 0.015, "{v}");
        m.apply(Action::Analysis)?;
        m.apply(Action::Compare)?;
        let mut r = Renderer::new(&st.device, &m.gpu, Rgba8UnormSrgb, size)?;
        let l = layout::build(&mut r, &m, size, 1., None);
        let y = l.image.y + 20.;
        let hit = Hit::at(&l.hits, Point::new(l.split, y)).unwrap();
        assert_eq!(hit.action, Action::Split);
        assert!((hit.value(Point::new(l.split, y)) - 0.5).abs() <= f32::EPSILON);
        assert_eq!(
            Hit::at(&l.hits, Point::new(l.split - 40., y))
                .unwrap()
                .action,
            Action::Pan
        );
        m.apply(Action::Right)?;
        let l = layout::build(&mut r, &m, size, 1., None);
        for k in DrtKind::ALL {
            let h = l
                .hits
                .iter()
                .find(|h| h.action == Action::Choose(k))
                .unwrap();
            assert_eq!(
                Hit::at(&l.hits, Point::new(h.rect.x + 5., h.rect.y + 5.))
                    .unwrap()
                    .action,
                h.action
            );
        }
        assert_eq!(
            Hit::at(&l.hits, Point::new(l.split, y)).unwrap().action,
            Action::Dismiss
        );
        Ok(())
    }
}
