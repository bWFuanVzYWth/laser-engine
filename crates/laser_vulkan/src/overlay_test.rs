//! 用同一份逻辑场景测试两种物理密度。设置 LASER_UI_PROBES 可保存原始读回图。
use super::*;
use crate::gpu::{Image, image_barrier};
use render2d::{
    Color, DrawList, Point, Rect,
    text::{TextStyle, TextSystem},
};
type TestResult<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const W: u32 = 640;
const H: u32 = 320;

fn scene(text: &mut TextSystem) -> TestResult<DrawList> {
    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(0., 0., W as f32, H as f32));
    let black = Color::linear(0., 0., 0., 1.);
    c.fill_rect(Rect::new(320., 0., 320., H as f32), Color::WHITE);
    for (dx, color) in [(0., Color::WHITE), (320., black)] {
        for (y, size) in [(8., 10.), (30., 13.), (56., 16.), (88., 24.), (132., 40.)] {
            let layout = text.layout(
                "Aa8 鬱永光 O0",
                300.,
                TextStyle {
                    font_size: size,
                    line_height: size * 1.25,
                    wrap: false,
                    ..Default::default()
                },
            )?;
            c.text(
                &text.resolve(&layout).unwrap(),
                Point::new(dx + 12.25, y + 0.375),
                color,
            );
        }
        for (i, width) in [0.25, 0.5, 1., 1.5].into_iter().enumerate() {
            c.fill_rect(
                Rect::new(dx + 12., 198. + i as f32 * 12., 96., width),
                color,
            );
        }
        // 相同宽度，不同像素相位。前者中心正好落在同一导数对的两个采样点之间。
        c.fill_rect(Rect::new(dx + 12., 244.75, 96., 0.5), color);
        c.fill_rect(Rect::new(dx + 12., 250.25, 96., 0.5), color);
        c.border(Rect::new(dx + 126.25, 198.25, 76., 38.), 10., 1., color);
        c.parallelogram(
            Point::new(dx + 220., 202.),
            Point::new(80., 22.),
            Point::new(0., 12.),
            color,
        );
        c.clipped(Rect::new(dx + 12.75, 260.75, 63.5, 31.5))
            .fill_rect(Rect::new(dx, 250., 92., 56.), color);
        c.rounded_rect(
            Rect::new(dx + 110.5, 260.5, 72., 32.),
            10.,
            color.opacity(0.5),
        );
        for i in 0..16 {
            c.fill_rect(
                Rect::new(dx + 210. + 6. * i as f32, 260., 6., 32.),
                color.opacity((i + 1) as f32 / 16.),
            );
        }
    }
    // 单位像素内 y=t，右边界 x=t² 或 t³，左边界 x=0。
    use render2d::OutlineSegment::*;
    for (x, cubic) in [(20., false), (22., true)] {
        let a = [x, 312.];
        let b = [x + 1., 313.];
        let d = [x, 313.];
        let curve = if cubic {
            Cubic([a, [x, 312. + 1. / 3.], [x, 312. + 2. / 3.], b])
        } else {
            Quadratic([a, [x, 312.5], b])
        };
        c.fill_path(&[curve, Line([b, d]), Line([d, a])], Color::WHITE);
    }
    c.rounded_rect(Rect::new(24., 312., 1., 1.), 0.5, Color::WHITE);
    c.fill_path(
        &[
            Line([[26., 312.], [27., 312.]]),
            Line([[27., 312.], [27., 313.]]),
            Line([[27., 313.], [26., 313.]]),
            Line([[26., 313.], [26., 312.]]),
            Line([[26.25, 312.25], [26.25, 312.75]]),
            Line([[26.25, 312.75], [26.75, 312.75]]),
            Line([[26.75, 312.75], [26.75, 312.25]]),
            Line([[26.75, 312.25], [26.25, 312.25]]),
        ],
        Color::WHITE,
    );
    // 同向内环、自交、描边和共边合成，均有独立面积解。
    let square = |x: f32, inset: f32| {
        let a = [x + inset, 312. + inset];
        let b = [x + 1. - inset, 312. + inset];
        let d = [x + inset, 313. - inset];
        let e = [x + 1. - inset, 313. - inset];
        [Line([a, b]), Line([b, e]), Line([e, d]), Line([d, a])]
    };
    for (x, rule) in [
        (28., render2d::FillRule::NonZero),
        (30., render2d::FillRule::EvenOdd),
    ] {
        let rings = [square(x, 0.), square(x, 0.25)].concat();
        c.fill_path_with_rule(&rings, rule, Color::WHITE);
    }
    c.fill_path(
        &[
            Line([[32., 312.], [33., 313.]]),
            Line([[33., 313.], [32., 313.]]),
            Line([[32., 313.], [33., 312.]]),
            Line([[33., 312.], [32., 312.]]),
        ],
        Color::WHITE,
    );
    c.stroke_path(&[Line([[34., 312.5], [37., 312.5]])], 0.5, Color::WHITE);
    let a = [38., 312.];
    let b = [39., 312.];
    let d = [39., 313.];
    let e = [38., 313.];
    c.fill_partition(&[
        (
            &[Line([a, b]), Line([b, d]), Line([d, a])],
            Color::linear(1., 0., 0., 1.),
        ),
        (
            &[Line([a, d]), Line([d, e]), Line([e, a])],
            Color::linear(0., 1., 0., 1.),
        ),
    ]);
    // 先写超白再压暗。若中间被 UNORM 裁剪则末值仅为 0.25。
    let hdr = Rect::new(40., 312., 1., 1.);
    c.fill_rect(hdr, Color::linear(2., 2., 2., 1.));
    c.fill_rect(hdr, Color::linear(0., 0., 0., 0.75));
    for _ in 0..64 {
        c.fill_rect(
            Rect::new(42., 312., 1., 1.),
            Color::WHITE.opacity(1. / 8192.),
        );
    }
    // 两个宽 0.5 的子像素矩形重叠 0.25，直接累加绕数会得到错误的 1.0。
    for (x, rule) in [
        (44., render2d::FillRule::NonZero),
        (46., render2d::FillRule::EvenOdd),
    ] {
        let strip = |left: f32| {
            let a = [left, 312.];
            let b = [left + 0.5, 312.];
            let d = [left + 0.5, 313.];
            let e = [left, 313.];
            [Line([a, b]), Line([b, d]), Line([d, e]), Line([e, a])]
        };
        c.fill_path_with_rule(&[strip(x), strip(x + 0.25)].concat(), rule, Color::WHITE);
    }
    Ok(list)
}

fn render_linear(gpu: &mut Gpu, overlay: &mut Overlay, frame: &Frame2d) -> TestResult<Vec<u8>> {
    render_clear(gpu, overlay, frame, 1.)
}
fn render_clear(
    gpu: &mut Gpu,
    overlay: &mut Overlay,
    frame: &Frame2d,
    alpha: f32,
) -> TestResult<Vec<u8>> {
    let [width, height] = frame.extent();
    let extent = vk::Extent2D { width, height };
    let target = Image::new(
        gpu,
        extent,
        vk::Format::R16G16B16A16_SFLOAT,
        vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::STORAGE,
    )?;
    let readback = Buffer::new(
        gpu,
        (width * height * 8) as u64,
        vk::BufferUsageFlags::TRANSFER_DST,
        true,
    )?;
    overlay.update(gpu, frame)?;
    let mut status = Ok(());
    gpu.record(|g, cmd| unsafe {
        use vk::{AccessFlags as A, ImageLayout as L, PipelineStageFlags as S};
        let d = &g.device;
        image_barrier(
            g,
            cmd,
            target.raw,
            L::UNDEFINED,
            L::GENERAL,
            (S::TOP_OF_PIPE, A::empty()),
            (S::TRANSFER, A::TRANSFER_WRITE),
        );
        d.cmd_clear_color_image(
            cmd,
            target.raw,
            L::GENERAL,
            &vk::ClearColorValue {
                float32: [0., 0., 0., alpha],
            },
            &[color_range()],
        );
        status = overlay.record(cmd, extent, target.raw);
        image_barrier(
            g,
            cmd,
            target.raw,
            L::GENERAL,
            L::TRANSFER_SRC_OPTIMAL,
            (S::COLOR_ATTACHMENT_OUTPUT, A::COLOR_ATTACHMENT_WRITE),
            (S::TRANSFER, A::TRANSFER_READ),
        );
        d.cmd_copy_image_to_buffer(
            cmd,
            target.raw,
            L::TRANSFER_SRC_OPTIMAL,
            readback.raw,
            &[vk::BufferImageCopy::default()
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })],
        );
        d.cmd_pipeline_barrier(
            cmd,
            S::TRANSFER,
            S::HOST,
            vk::DependencyFlags::empty(),
            &[vk::MemoryBarrier::default()
                .src_access_mask(A::TRANSFER_WRITE)
                .dst_access_mask(A::HOST_READ)],
            &[],
            &[],
        );
    })?;
    let fence = unsafe {
        gpu.device
            .create_fence(&vk::FenceCreateInfo::default(), None)?
    };
    let mut submitted = Default::default();
    gpu.submit_commands(&mut submitted, None, fence, None)?;
    unsafe {
        gpu.device.wait_for_fences(&[fence], true, u64::MAX)?;
        gpu.device.destroy_fence(fence, None);
    }
    submitted.recycle(gpu);
    overlay.submitted();
    overlay.completed();
    overlay.detach();
    status?;
    Ok(readback.read()?)
}

fn render(gpu: &mut Gpu, overlay: &mut Overlay, frame: &Frame2d) -> TestResult<Vec<u8>> {
    // 直接读取合成域的半精度结果，独立在 CPU 编码供原有 PNG 对照。
    let bytes = render_linear(gpu, overlay, frame)?;
    Ok(bytes
        .chunks_exact(2)
        .enumerate()
        .map(|(i, p)| {
            let v = half::f16::from_le_bytes([p[0], p[1]]).to_f32();
            assert!(v.is_finite());
            let encoded = if i % 4 == 3 {
                v
            } else if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            (encoded * 255.).round() as u8
        })
        .collect())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_quality() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut overlay = Overlay::new(&gpu)?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let list = scene(&mut text)?;
    let mut frame = Frame2d::default();
    frame.set_filter(ReconstructionFilter::Box);
    let mut native = Vec::new();
    for scale in [1, 8] {
        let w = W * scale;
        let h = H * scale;
        frame.prepare(&list, &mut text, [w, h], scale as f32)?;
        let bytes = render(&mut gpu, &mut overlay, &frame)?;
        let px = |x, y| bytes[((y * w + x) * 4) as usize];
        assert_eq!(px(0u32, 0u32), 0);
        assert_eq!(px(w - 1, 0), 255);
        assert!(px(140 * scale, 276 * scale).abs_diff(188) <= 1);
        for row in [8, 30, 56, 88, 132] {
            let ink = (row * scale..(row + 18) * scale)
                .any(|y| (10 * scale..300 * scale).any(|x| px(x, y) > 128));
            assert!(ink);
        }
        if scale == 1 {
            native = bytes.clone();
        } else {
            compare(&native, &bytes);
        }
        if let Some(dir) = std::env::var_os("LASER_UI_PROBES") {
            let path = std::path::PathBuf::from(dir).join(format!("quality-{scale}x.png"));
            let mut enc =
                png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
            enc.write_header()?.write_image_data(&bytes)?;
        }
    }
    frame.set_filter(ReconstructionFilter::Mitchell);
    frame.prepare(&list, &mut text, [W, H], 1.)?;
    check_grid(&mut gpu, &mut overlay, &mut text)?;
    assert!(frame.jump_stats().unwrap().edges > 0);
    assert_eq!(frame.grid_dispatch().1, 0);
    // 非整数 DPI 下预计算和直接积分必须使用相同像素局部坐标。
    frame.set_grid_budget(0);
    frame.prepare(&list, &mut text, [800, 400], 1.25)?;
    let reference = render_linear(&mut gpu, &mut overlay, &frame)?;
    frame.set_grid_budget(u64::MAX);
    frame.prepare(&list, &mut text, [800, 400], 1.25)?;
    assert!(
        reference == render_linear(&mut gpu, &mut overlay, &frame)?,
        "grid changed fractional DPI output"
    );
    frame.prepare(&list, &mut text, [W, H], 1.)?;
    let filtered = render(&mut gpu, &mut overlay, &frame)?;
    if let Some(dir) = std::env::var_os("LASER_UI_PROBES") {
        let path = std::path::PathBuf::from(dir).join("mitchell.png");
        let mut enc =
            png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), W, H);
        enc.set_color(png::ColorType::Rgba);
        enc.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
        enc.write_header()?.write_image_data(&filtered)?;
    }
    assert_ne!(filtered, native);
    frame.set_filter(ReconstructionFilter::Box);
    frame.prepare(&list, &mut text, [W, H], 1.)?;
    assert_eq!(render(&mut gpu, &mut overlay, &frame)?, native);
    // 相同容量下替换逐帧路径。持久字形前缀仍驻留，不能跳过路径尾部上传。
    let prefix = frame.persistent_bytes();
    assert!(prefix > 0 && prefix < frame.outlines().len());
    for (x, expected) in [(10., 188u8), (10.5, 225u8)] {
        use render2d::OutlineSegment::Line;
        let mut dynamic = DrawList::new();
        dynamic.canvas(Rect::new(0., 0., 16., 16.)).fill_path(
            &[
                Line([[10., 10.], [11., 10.]]),
                Line([[11., 10.], [x, 11.]]),
                Line([[x, 11.], [10., 11.]]),
                Line([[10., 11.], [10., 10.]]),
            ],
            Color::WHITE,
        );
        frame.prepare(&dynamic, &mut text, [16, 16], 1.)?;
        assert_eq!(frame.persistent_bytes(), prefix);
        let data = render(&mut gpu, &mut overlay, &frame)?;
        assert!(data[(10 * 16 + 10) * 4].abs_diff(expected) <= 1);
    }
    check_visibility(&mut gpu, &mut overlay, &mut text)?;
    check_mitchell(&mut gpu, &mut overlay, &mut text)?;
    drop(overlay);
    let errors = gpu.validation_events.take().unwrap();
    drop(gpu);
    assert_eq!(errors.into_iter().count(), 0);
    Ok(())
}

// 以黑底白色图元的线性亮度估计覆盖率，保留原始采样供肉眼检查。
// 单像素解析解独立于高分辨率对照图，允许 sRGB8 量化误差。
fn compare(native: &[u8], dense: &[u8]) {
    let linear: [f64; 256] = std::array::from_fn(|i| {
        let c = i as f64 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    for (x, y, expected) in [
        (44, 312, 0.75),
        (46, 312, 0.5),
        (28, 312, 1.),
        (30, 312, 0.75),
        (32, 312, 0.5),
        (35, 312, 0.5),
        (38, 312, 0.5),
        (40, 312, 0.5),
        (20, 312, 1. / 3.),
        (22, 312, 0.25),
        (24, 312, std::f64::consts::FRAC_PI_4),
        (26, 312, 0.75),
        (12, 260, 0.0625),
        (20, 244, 0.25),
        (20, 245, 0.25),
        (20, 250, 0.5),
    ] {
        let actual = linear[native[4 * (y * W as usize + x)] as usize];
        assert!(
            (actual - expected).abs() < 0.008,
            "pixel ({x},{y}) expected {expected}, got {actual}"
        );
    }
    assert!(native[4 * (312 * W as usize + 38) + 1].abs_diff(188) <= 1);
    let faint = linear[native[4 * (312 * W as usize + 42)] as usize];
    assert!(
        (faint - (1. - (1. - 1. / 8192f64).powi(64))).abs() < 0.0006,
        "faint {faint}"
    );
    for (name, xs, ys) in [
        ("10px", 0..315, 0..29),
        ("13px", 0..315, 29..55),
        ("16px", 0..315, 55..85),
        ("24px", 0..315, 85..125),
        ("40px", 0..315, 125..188),
        ("thin", 0..115, 190..241),
        ("phase A", 16..104, 243..248),
        ("phase B", 16..104, 248..254),
        ("border", 115..210, 190..247),
        ("quad", 210..315, 190..247),
        ("clip", 0..92, 254..309),
        ("rounded", 100..190, 254..309),
    ] {
        let mut sum = 0.;
        let mut peak = 0f64;
        let mut reference = 0.;
        let mut actual = 0.;
        let mut count = 0;
        for y in ys {
            for x in xs.clone() {
                let a = linear[native[4 * (y * W as usize + x)] as usize];
                let mut b = 0.;
                for v in 8 * y..8 * y + 8 {
                    for u in 8 * x..8 * x + 8 {
                        b += linear[dense[4 * (v * 8 * W as usize + u)] as usize] / 64.;
                    }
                }
                if a.max(b) > 0.001 {
                    count += 1;
                    sum += (a - b).abs();
                }
                peak = peak.max((a - b).abs());
                actual += a;
                reference += b;
            }
        }
        assert!(reference > 0.);
        assert!(
            peak < 0.015 && sum / (count as f64) < 0.004,
            "{name} coverage drift, peak {peak}"
        );
        eprintln!(
            "{name}: mean {:.4}, max {peak:.4}, area {:+.2}%",
            sum / count as f64,
            100. * (actual / reference - 1.)
        );
    }
}

// 完全使用普通绘制命令。读取原始 FP16，检验子像素位置、层序及批次边界。
fn check_visibility(gpu: &mut Gpu, overlay: &mut Overlay, text: &mut TextSystem) -> TestResult<()> {
    use render2d::OutlineSegment::{Line, Quadratic};
    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(0., 0., 32., 4.));
    let red = Color::linear(1., 0., 0., 1.);
    let green = Color::linear(0., 1., 0., 1.);
    for x in [0., 1., 2., 3.] {
        c.fill_rect(Rect::new(x, 0., 0.5, 1.), red);
    }
    c.fill_rect(Rect::new(0.5, 0., 0.5, 1.), green);
    c.fill_rect(Rect::new(1., 0., 0.5, 1.), green);
    c.fill_rect(Rect::new(2.25, 0., 0.5, 1.), green);
    c.fill_rect(Rect::new(3., 0., 0.5, 1.), green.opacity(0.25));
    c.clipped(Rect::new(4., 0., 0.375, 1.))
        .fill_rect(Rect::new(4., 0., 1., 1.), red);
    c.clipped(Rect::new(4.375, 0., 0.625, 1.))
        .fill_rect(Rect::new(4., 0., 1., 1.), green);
    for x in [5., 6.] {
        let a = [x, 0.];
        let b = [x + 1., 0.];
        let d = [x + 1., 1.];
        let e = [x, 1.];
        if x == 5. {
            c.fill_path(&[Line([a, b]), Line([b, d]), Line([d, a])], red);
            c.fill_path(&[Line([a, d]), Line([d, e]), Line([e, a])], green);
        } else {
            let q = [x, 0.5];
            c.fill_path(&[Quadratic([a, q, d]), Line([d, e]), Line([e, a])], red);
            c.fill_path(&[Line([a, b]), Line([b, d]), Quadratic([d, q, a])], green);
        }
    }
    for color in [red, green] {
        c.rounded_rect(Rect::new(7., 0., 1., 1.), 0.5, color);
    }
    // 透明层夹在部分覆盖的两层之间，前景没有覆盖右半像素。
    c.fill_rect(Rect::new(8., 0., 0.5, 1.), red);
    c.fill_rect(Rect::new(8., 0., 1., 1.), Color::linear(0., 0., 1., 0.5));
    c.fill_rect(Rect::new(8., 0., 0.5, 1.), green);
    // 处理跨块、负方向基向量以及重复图元。
    for color in [red, green] {
        c.parallelogram(
            Point::new(16.75, 0.),
            Point::new(-1.5, 0.),
            Point::new(0., 1.),
            color,
        );
    }
    // 不共享边的交叉遮罩。两条对角线相交，重合的三角区面积为 1/4。
    let a = [9., 0.];
    let b = [10., 0.];
    let d = [10., 1.];
    let e = [9., 1.];
    c.fill_path(&[Line([a, b]), Line([b, d]), Line([d, a])], red);
    c.fill_path(&[Line([a, b]), Line([b, e]), Line([e, a])], green);
    // 选择非二进制分数验证按几何边界切分，不依赖固定采样网格。
    c.fill_rect(Rect::new(10., 0., 0.6, 1.), red);
    c.fill_rect(Rect::new(10.2, 0., 0.7, 1.), green.opacity(0.5));
    let mut frame = Frame2d::default();
    frame.set_filter(ReconstructionFilter::Box);
    frame.prepare(&list, text, [32, 4], 1.)?;
    let data = render_linear(gpu, overlay, &frame)?;
    for (x, expected) in [
        (0, [0.5, 0.5, 0.]),
        (1, [0., 0.5, 0.]),
        (2, [0.25, 0.5, 0.]),
        (3, [0.375, 0.125, 0.]),
        (4, [0.375, 0.625, 0.]),
        (5, [0.5, 0.5, 0.]),
        (6, [1. / 3., 2. / 3., 0.]),
        (7, [0., std::f32::consts::FRAC_PI_4, 0.]),
        (8, [0., 0.5, 0.25]),
        (9, [0.25, 0.5, 0.]),
        (10, [0.4, 0.35, 0.]),
        (15, [0., 0.75, 0.]),
        (16, [0., 0.75, 0.]),
    ] {
        let actual: [f32; 3] = std::array::from_fn(|channel| {
            let i = x * 8 + channel * 2;
            half::f16::from_le_bytes([data[i], data[i + 1]]).to_f32()
        });
        eprintln!("visibility {x}: {actual:?}");
        let tolerance = if matches!(x, 6 | 7 | 10) {
            0.0005
        } else {
            0.00001
        };
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() < tolerance,
                "pixel {x}: {actual:?} expected {expected:?}"
            );
        }
    }
    Ok(())
}

// 用独立的 f64 核原函数验证 GPU 线性读回，包含负瓣、边界延拓和跨块访问。
fn check_mitchell(gpu: &mut Gpu, overlay: &mut Overlay, text: &mut TextSystem) -> TestResult<()> {
    fn primitive(x: f64) -> f64 {
        let t = x.abs().min(2.);
        x.signum()
            * if t <= 1. {
                7. * t.powi(4) / 24. - 2. * t.powi(3) / 3. + 8. * t / 9.
            } else {
                0.5 - 7. * (2. - t).powi(4) / 72. + (2. - t).powi(3) / 9.
            }
    }
    let mut list = DrawList::new();
    let mut canvas = list.canvas(Rect::new(0., 0., 35., 33.));
    // 竖向阶跃在块边界，横向细线仅半像素。
    canvas.fill_rect(Rect::new(16., 0., 19., 33.), Color::WHITE);
    canvas.fill_rect(Rect::new(0., 16.25, 10., 0.5), Color::WHITE);
    let mut frame = Frame2d::default();
    frame.prepare(&list, text, [35, 33], 1.)?;
    // 模拟设备绑定上限：差一个字时拒绝，同一帧恢复上限后可以重试。
    let limit = overlay.limit;
    let needed = frame.tile_count() * 2048;
    overlay.limit = needed - 4;
    let error = overlay.update(gpu, &frame).unwrap_err();
    assert!(error.to_string().contains(&needed.to_string()), "{error}");
    assert_eq!(overlay.count, 0);
    overlay.limit = needed;
    overlay.update(gpu, &frame)?;
    overlay.limit = limit;
    let read = render_linear(gpu, overlay, &frame)?;
    let value = |x: usize, y: usize| {
        let i = 8 * (y * 35 + x);
        half::f16::from_le_bytes([read[i], read[i + 1]]).to_f64()
    };
    for y in 0..33 {
        for x in 12..35 {
            let expected = 0.5 + primitive(x as f64 + 0.5 - 16.);
            assert!(
                (value(x, y) - expected).abs() < 0.001,
                "step ({x},{y}) {} vs {expected}",
                value(x, y)
            );
        }
        let expected = primitive(16.75 - y as f64 - 0.5) - primitive(16.25 - y as f64 - 0.5);
        assert!(
            (value(4, y) - expected).abs() < 0.0005,
            "line {y}: {} vs {expected}",
            value(4, y)
        );
    }
    eprintln!(
        "Mitchell step: {:?}, 0.5px line: {:?}",
        (13..19).map(|x| value(x, 5)).collect::<Vec<_>>(),
        (14..19).map(|y| value(4, y)).collect::<Vec<_>>()
    );
    // 被不透明底色遮住的斜边仅用于强制完整二维求值。逐位比较线性 FP16。
    let mut draw = |full: bool| -> TestResult<Vec<u8>> {
        let mut list = DrawList::new();
        let bounds = Rect::new(0., 0., 101., 79.);
        let mut c = list.canvas(bounds);
        if full {
            c.parallelogram(
                Point::new(-2., 0.),
                Point::new(104., 0.),
                Point::new(1., 79.),
                Color::WHITE,
            );
        }
        c.fill_rect(bounds, Color::linear(0.125, 0.25, 0.5, 1.));
        let rect = Rect::new(3.25, 4.5, 94., 70.);
        c.rounded_rect(rect, 12., Color::WHITE.opacity(0.375));
        c.border(rect, 12., 2.25, Color::WHITE);
        c.clipped(Rect::new(25.375, 18.75, 60., 45.))
            .fill_rect(bounds, Color::linear(0.5, 0.25, 0., 0.5));
        frame.prepare(&list, text, [101, 79], 1.)?;
        render_linear(gpu, overlay, &frame)
    };
    let expected = draw(true)?;
    let actual = draw(false)?;
    assert!(actual == expected, "axis reuse changed linear output");
    Ok(())
}

// 同一字形的两次绘制具有不同表地址，仍需识别为相同遮罩。
// 超过 64 个子区域的单调段需要跨工作组拼接。包含反向、近切线和小数裁剪。
fn check_grid(gpu: &mut Gpu, overlay: &mut Overlay, text: &mut TextSystem) -> TestResult<()> {
    use render2d::OutlineSegment::{Cubic, Line, Quadratic};
    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(0., 0., 321., 145.));
    let style = TextStyle {
        font_size: 36.,
        line_height: 44.,
        ..Default::default()
    };
    let layout = text.layout("8鬱O", 150., style)?;
    let glyphs = text.resolve(&layout).unwrap();
    for color in [
        Color::linear(1., 0., 0., 0.6),
        Color::linear(0., 1., 0., 0.5),
    ] {
        c.text(&glyphs, Point::new(25.25, 0.125), color);
    }
    let a = [-2.125, 54.5];
    let b = [315.625, 80.25];
    let d = [-2.125, 135.75];
    c.clipped(Rect::new(35.125, 52., 251.25, 90.)).fill_path(
        &[
            Cubic([a, [-2.125, 54.5], [315.625, 54.501], b]),
            Quadratic([b, [315.5, 135.75], d]),
            Line([d, a]),
        ],
        Color::WHITE,
    );
    let mut frame = Frame2d::default();
    frame.prepare(&list, text, [321, 145], 1.)?;
    let (_, jobs, _) = frame.grid_dispatch();
    assert!(frame.jump_stats().unwrap().edges > 0);
    assert_eq!(jobs, 0);
    frame.set_cache_enabled(true);
    let accelerated = render_linear(gpu, overlay, &frame)?;
    assert_eq!(overlay.work(), (frame.tile_count(), jobs));
    frame.prepare(&list, text, [321, 145], 1.)?;
    assert!(render_linear(gpu, overlay, &frame)? == accelerated);
    assert_eq!(overlay.work(), (0, 0));
    let mut reference_overlay = Overlay::new(gpu)?;
    for x in [30.5, 31.75, 68.25, 280.5, -100.] {
        let mut changed = list.clone();
        changed
            .canvas(Rect::new(0., 0., 321., 145.))
            .fill_rect(Rect::new(x, 16., 6., 9.), Color::linear(2., 0., 1., 0.45));
        frame.prepare(&changed, text, [321, 145], 1.)?;
        let actual = render_linear(gpu, overlay, &frame)?;
        if x == 31.75 {
            let (dirty, selected) = overlay.work();
            assert_eq!(dirty, frame.tile_count());
            assert_eq!(selected, 0);
        }
        let mut full = Frame2d::default();
        full.prepare(&changed, text, [321, 145], 1.)?;
        assert!(
            actual == render_linear(gpu, &mut reference_overlay, &full)?,
            "incremental mismatch at {x}"
        );
    }
    overlay.update(gpu, &frame)?;
    frame.prepare(&list, text, [321, 145], 1.)?;
    assert!(render_linear(gpu, overlay, &frame)? == accelerated);
    assert_eq!(overlay.work().0, frame.tile_count());
    frame.set_grid_budget(0);
    frame.prepare(&list, text, [321, 145], 1.)?;
    let reference = render_linear(gpu, overlay, &frame)?;
    assert!(
        reference == accelerated,
        "grid changed repeated glyphs or long curves"
    );
    // 第二个字形引用第一个的表。仅第二个变色时也要重新调度共享任务。
    let layout = text.layout(
        "8",
        48.,
        TextStyle {
            font_size: 24.,
            ..style
        },
    )?;
    let glyph = text.resolve(&layout).unwrap();
    let scenes = [Color::WHITE, Color::linear(2., 0., 0., 0.5)].map(|color| {
        let mut list = DrawList::new();
        let mut canvas = list.canvas(Rect::new(0., 0., 192., 64.));
        canvas.text(&glyph, Point::new(8., 4.), Color::WHITE);
        canvas.text(&glyph, Point::new(104.25, 4.), color);
        list
    });
    frame.set_grid_budget(u64::MAX);
    for (i, scene) in scenes.iter().enumerate() {
        frame.prepare(scene, text, [192, 64], 1.)?;
        let actual = render_linear(gpu, overlay, &frame)?;
        if i == 1 {
            let (dirty, jobs) = overlay.work();
            assert!(dirty > 0 && dirty < frame.tile_count() && jobs > 0);
        }
        let mut direct = Frame2d::default();
        direct.set_grid_budget(0);
        direct.prepare(scene, text, [192, 64], 1.)?;
        assert!(actual == render_linear(gpu, &mut reference_overlay, &direct)?);
    }
    Ok(())
}

// 直接比较线性半精度目标，避免最终显示编码掩盖覆盖误差。
#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_edge_rows() -> TestResult<()> {
    use render2d::OutlineSegment::{Cubic, Line, Quadratic};
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut normal = Overlay::new(&gpu)?;
    normal.options.edge_rows = false;
    let mut edges = Overlay::new(&gpu)?;
    edges.options.edge_rows = true;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    // 两条逐边管线都要覆盖视口延拓、跨带回退、两段交界和没有交点表的情况。
    for (mut frame, kernel) in [
        (Frame2d::default(), Kernel::Edge),
        (Frame2d::with_spatial_index(), Kernel::SpatialEdge),
    ] {
        for budget in [0, u64::MAX] {
            frame.set_grid_budget(budget);
            for phase in [0., 0.125, 0.37, 0.9375] {
                let mut list = DrawList::new();
                let mut c = list.canvas(Rect::new(0., 0., 513., 281.));
                for (y, size) in [(0., 9.), (19., 20.)] {
                    let layout = text.layout(
                        "鬱O8",
                        510.,
                        TextStyle {
                            font_size: size,
                            line_height: size * 1.2,
                            wrap: false,
                            ..Default::default()
                        },
                    )?;
                    c.text(
                        &text.resolve(&layout).unwrap(),
                        Point::new(phase - 1., y + phase),
                        Color::linear(2., 0.15, 0.3, 0.71),
                    );
                }
                // 小路径经分离证明走逐边特化，大路径必须走 Jump。
                frame.prepare(&list, &mut text, [513, 281], 1.)?;
                let expected = render_linear(&mut gpu, &mut normal, &frame)?;
                let actual = render_linear(&mut gpu, &mut edges, &frame)?;
                assert!(edges.work.batches[1].count > 0);
                assert_eq!(edges.work.batches[1].kernel, kernel);
                compare_reference(&frame, None, &expected, &actual, 61);
                let layout = text.layout(
                    "鬱O8",
                    510.,
                    TextStyle {
                        font_size: 133.,
                        line_height: 159.6,
                        wrap: false,
                        ..Default::default()
                    },
                )?;
                let mut c = list.canvas(Rect::new(0., 0., 513., 281.));
                c.text(
                    &text.resolve(&layout).unwrap(),
                    Point::new(phase - 1., 50. + phase),
                    Color::linear(2., 0.15, 0.3, 0.71),
                );
                for x in [phase - 2., phase + 86., phase + 493.] {
                    let a = [x, 212.5];
                    let b = [x + 48.73, 251.0625];
                    let d = [x + 0.025, 285.];
                    c.fill_path(
                        &[
                            Cubic([a, [x, 212.5], [x + 48.73, 212.501], b]),
                            Quadratic([b, [x + 48.6, 285.], d]),
                            Line([d, a]),
                        ],
                        Color::WHITE,
                    );
                }
                frame.prepare(&list, &mut text, [513, 281], 1.)?;
                let expected = render_linear(&mut gpu, &mut normal, &frame)?;
                let actual = render_linear(&mut gpu, &mut edges, &frame)?;
                assert_eq!(edges.work.batches[2].kernel, Kernel::Jump);
                assert!(edges.work.batches[2].count > 0);
                let raw = Frame2d::reference_geometry(&list, &mut text, frame.extent())?;
                compare_reference(&frame, Some(&raw), &expected, &actual, 61);
            }
        }
    }
    Ok(())
}

// 对单调曲线按四条格边切分。用 f64 二分求交，直接积分原次数的 Bernstein 多项式。
fn reference_edge(p: [[f64; 2]; 4], n: usize) -> f64 {
    if p[0][1].min(p[n][1]) >= 0.25 || p[0][1].max(p[n][1]) <= 0. || p[0][0].max(p[n][0]) <= 0. {
        return 0.;
    }
    if p[0][0].min(p[n][0]) >= 0.25 {
        return (p[n][1].clamp(0., 0.25) - p[0][1].clamp(0., 0.25)) * 0.25;
    }
    let eval = |t: f64| {
        let mut q = p;
        for l in (2..=n).rev() {
            for i in 0..l {
                for k in 0..2 {
                    q[i][k] += t * (q[i + 1][k] - q[i][k]);
                }
            }
        }
        (
            q[0][0] + t * (q[1][0] - q[0][0]),
            q[0][1] + t * (q[1][1] - q[0][1]),
            n as f64 * (q[1][1] - q[0][1]),
        )
    };
    let mut cuts = [0., 1., 1., 1., 1., 1.];
    let mut len = 2;
    for k in 0..2 {
        for v in [0., 0.25] {
            if v <= p[0][k].min(p[n][k]) || v >= p[0][k].max(p[n][k]) {
                continue;
            }
            let (mut lo, mut hi) = (0., 1.);
            for _ in 0..54 {
                let t = (lo + hi) * 0.5;
                let (x, y, _) = eval(t);
                if ([x, y][k] < v) == (p[0][k] < p[n][k]) {
                    lo = t;
                } else {
                    hi = t;
                }
            }
            cuts[len] = (lo + hi) * 0.5;
            len += 1;
        }
    }
    cuts[..len].sort_unstable_by(f64::total_cmp);
    let mut area = 0.;
    for pair in cuts[..len].windows(2) {
        let mid = (pair[0] + pair[1]) * 0.5;
        let y = eval(mid).1;
        if !(0.0..0.25).contains(&y) {
            continue;
        }
        let half = (pair[1] - pair[0]) * 0.5;
        let f = |t| {
            let (x, _, dy) = eval(t);
            x.clamp(0., 0.25) * dy
        };
        let d = half * 0.6_f64.sqrt();
        area += half * (8. * f(mid) + 5. * (f(mid - d) + f(mid + d))) / 9.;
    }
    area
}

// 从上传前的 FP32 轮廓读取各边一次，绕过 GPU 分带筛选、交点表、扫描和 FP16 中间量。
// 仅用于本测试的单位缩放、无裁剪且互相分离的路径。
fn edge_reference(frame: &Frame2d, raw: Option<&RawGeometry>, x: usize, y: usize) -> [f64; 3] {
    let (items, data): (&[[f32; 12]], &[u32]) = match raw {
        Some((items, data)) => (items, data),
        None => (
            bytemuck::cast_slice(frame.instances()),
            bytemuck::cast_slice(frame.outlines()),
        ),
    };
    let weights = [3925., 3067., 1813., 667., 41., -153., -119., -25.];
    let weight = |i: usize| weights[7usize.saturating_sub(i).max(i.saturating_sub(8))] / 18432.;
    let mut out = [0.; 3];
    for item in items {
        let v = item.map(f64::from);
        let pos = [x as f64, y as f64];
        if (0..2).any(|k| v[k] >= pos[k] + 2.5 || v[k] + v[k + 2] <= pos[k] - 1.5) {
            continue;
        }
        let mut curves = vec![];
        for band in 0..v[10] as usize {
            let slot = item[9].to_bits() as usize + band * 2;
            for &tag in &data[data[slot] as usize..data[slot + 1] as usize] {
                if ((tag >> 26) & 15) as usize != band {
                    continue;
                }
                let addr = (tag & 0x03ff_ffff) as usize * 8;
                let n = (tag >> 30) as usize;
                let mut points = [[0.; 2]; 4];
                for j in 0..=n {
                    for k in 0..2 {
                        points[j][k] =
                            v[k] + v[k + 2] * f32::from_bits(data[addr + 2 * j + k]) as f64;
                    }
                }
                curves.push((points, n));
            }
        }
        for j in 0..16 {
            for i in 0..16 {
                let o = [i, j].map(|a| a as f64 * 0.25 - 1.5);
                let origin: [f64; 2] = std::array::from_fn(|k| {
                    (pos[k] + o[k]).clamp(0., frame.extent()[k] as f64 - 0.25)
                });
                let mut area = 0.;
                for &(p, n) in &curves {
                    area += reference_edge(p.map(|q| [q[0] - origin[0], q[1] - origin[1]]), n);
                }
                for k in 0..3 {
                    out[k] += weight(i) * weight(j) * v[k + 4] * (area.abs() * 16.).min(1.);
                }
            }
        }
    }
    out
}

type RawGeometry = (Vec<[f32; 12]>, Vec<u32>);
fn compare_reference(
    frame: &Frame2d,
    raw: Option<&RawGeometry>,
    expected: &[u8],
    actual: &[u8],
    step: usize,
) {
    assert_eq!(expected.len(), actual.len());
    let width = frame.extent()[0] as usize;
    let mut count = 0;
    let mut peak = [0.0_f64; 2];
    let mut squared = [0.0_f64; 2];
    let mut changed = 0;
    let mut changed_peak = [0.0_f64; 2];
    for (i, (a, b)) in expected
        .chunks_exact(8)
        .zip(actual.chunks_exact(8))
        .enumerate()
    {
        // 检查所有变化像素，同时抽查未变化的非空像素。
        if a == b && (i % step != 0 || a[..6] == [0; 6]) {
            continue;
        }
        changed += usize::from(a != b);
        let reference = edge_reference(frame, raw, i % width, i / width);
        for (variant, px) in [a, b].iter().enumerate() {
            for k in 0..3 {
                let v = half::f16::from_le_bytes([px[k * 2], px[k * 2 + 1]]).to_f64();
                let err = (v - reference[k]).abs();
                assert!(err.is_finite());
                peak[variant] = peak[variant].max(err);
                if a != b {
                    changed_peak[variant] = changed_peak[variant].max(err);
                }
                squared[variant] += err * err;
            }
        }
        count += 1;
    }
    assert!(count > 0);
    let rms = squared.map(|v| (v / (3 * count) as f64).sqrt());
    eprintln!(
        "changed={changed} checked={count} changed_peak={changed_peak:?} peak={peak:?} rms={rms:?}"
    );
    // 线性 HDR 测试色最高为 2，峰值容差覆盖中间 FP16 量化。
    assert!(peak[1] < 0.003 && rms[1] <= rms[0] + 0.0001);
    assert!(changed_peak[1] <= changed_peak[0] + 0.0005);
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_spatial() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut plain = Frame2d::default();
    let mut indexed = Frame2d::with_spatial_index();
    let mut reference = Overlay::new(&gpu)?;
    reference.options.edge_rows = false;
    for (size, label) in [(1500., "鬱"), (980., "O"), (650., "8")] {
        let layout = text.layout(
            label,
            2100.,
            TextStyle {
                font_size: size,
                raster_scale: 0.25,
                line_height: size * 1.2,
                wrap: false,
                ..Default::default()
            },
        )?;
        let mut list = DrawList::new();
        list.canvas(Rect::new(0., 0., 1585., 1813.)).text(
            &text.resolve(&layout).unwrap(),
            Point::new(0.375, 0.125),
            Color::linear(1.5, 0.34, 0.5, 0.73),
        );
        let extent = [1585, 1813];
        plain.prepare(&list, &mut text, extent, 1.)?;
        indexed.prepare(&list, &mut text, extent, 1.)?;
        let expected = render_linear(&mut gpu, &mut reference, &plain)?;
        for edge in [false, true] {
            let mut overlay = Overlay::new(&gpu)?;
            overlay.options.edge_rows = edge;
            let actual = render_linear(&mut gpu, &mut overlay, &indexed)?;
            assert_eq!(overlay.work.batches[2].kernel, Kernel::Jump);
            assert!(overlay.work.batches[2].count > 0);
            let raw = Frame2d::reference_geometry(&list, &mut text, extent)?;
            eprintln!(
                "size={size} edge={edge} index={:?}",
                indexed.spatial_stats()
            );
            compare_reference(&indexed, Some(&raw), &expected, &actual, 4093);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_area_reuse() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    for label in ["O8", "I"] {
        let layout = text.layout(
            label,
            80.,
            TextStyle {
                font_size: 20.,
                line_height: 26.,
                wrap: false,
                ..Default::default()
            },
        )?;
        let mut list = DrawList::new();
        let mut c = list.canvas(Rect::new(0., 0., 768., 384.));
        for row in 0..10 {
            for col in 0..12 {
                // 最后一个实例单独占一个低频相位。
                let x = 4.125
                    + col as f32 * 60.
                    + (row % 3) as f32 * 0.25
                    + if row == 9 && col == 11 { 0.0625 } else { 0. };
                let y = 3.375 + row as f32 * 36.;
                c.text(
                    &text.resolve(&layout).unwrap(),
                    Point::new(x, y),
                    Color::linear(1.5, 0.2, 0.4, 0.3 + col as f32 * 0.04),
                );
            }
        }
        let mut edited = list.clone();
        edited
            .canvas(Rect::new(0., 0., 768., 384.))
            .fill_rect(Rect::new(12., 7., 5., 12.), Color::WHITE);
        let mut reference = Overlay::new(&gpu)?;
        reference.options.edge_rows = false;
        reference.options.area_enabled = false;
        reference.options.stamp_enabled = false;
        for (stamp, mut frame) in [
            (false, Frame2d::default()),
            (false, Frame2d::with_spatial_index()),
            (true, Frame2d::default()),
            (true, Frame2d::with_spatial_index()),
        ] {
            let mut overlay = Overlay::new(&gpu)?;
            overlay.options.edge_rows = false;
            overlay.options.area_enabled = true;
            overlay.options.stamp_enabled = stamp;
            let mut first = Vec::new();
            frame.set_cache_enabled(true);
            for (step, scene) in [&list, &list, &edited, &list].into_iter().enumerate() {
                frame.prepare(scene, &mut text, [768, 384], 1.)?;
                let mut full = Frame2d::default();
                full.prepare(scene, &mut text, [768, 384], 1.)?;
                let a = render_linear(&mut gpu, &mut reference, &full)?;
                let b = render_linear(&mut gpu, &mut overlay, &frame)?;
                if step == 0 {
                    assert!(overlay.work.area.count > 0);
                    assert_eq!(overlay.work.stamp.hits > 0, stamp);
                    if stamp {
                        first = b.clone();
                    }
                    if label == "I" {
                        let (_, jobs, bytes) = frame.grid_dispatch();
                        assert_eq!((jobs, bytes, overlay.work.area.base), (0, 0, 0));
                        assert!(overlay.pipelines[Kernel::Grid as usize].is_none());
                    }
                    compare_reference(&frame, None, &a, &b, 521);
                } else if stamp || step >= 2 {
                    if step == 1 {
                        assert_eq!(overlay.work().0, 0);
                    } else {
                        assert_eq!(overlay.work().0, frame.tile_count());
                    }
                    if stamp && step != 2 {
                        assert!(first == b);
                    }
                    let mut uncached = Overlay::new(&gpu)?;
                    uncached.options.edge_rows = false;
                    uncached.options.area_enabled = true;
                    uncached.options.stamp_enabled = stamp;
                    assert!(render_linear(&mut gpu, &mut uncached, &full)? == b);
                } else {
                    assert_eq!(overlay.work.area.count, 0);
                    assert!(overlay.work().0 < frame.tile_count());
                    assert!(a == b);
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_glyph_phases() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut reference = Overlay::new(&gpu)?;
    reference.options.edge_rows = false;
    reference.options.stamp_enabled = false;
    reference.options.area_enabled = false;
    reference.options.glyph_enabled = false;
    let mut candidate = Overlay::new(&gpu)?;
    candidate.options.glyph_enabled = true;
    candidate.options.edge_rows = false;
    candidate.options.area_enabled = false;
    candidate.options.stamp_enabled = false;
    let mut f = Frame2d::default();
    f.set_cache_enabled(true);
    for label in ["O8", "I", "永", "鬱"] {
        let layout = text.layout(
            label,
            80.,
            TextStyle {
                font_size: 20.,
                line_height: 26.,
                wrap: false,
                ..Default::default()
            },
        )?;
        let mut list = DrawList::new();
        let mut c = list.canvas(Rect::new(0., 0., 640., 448.));
        for i in 0..128 {
            let x = 6. + (i % 16) as f32 * 39. + (i % 16) as f32 / 32.;
            let y = 5. + (i / 16) as f32 * 48. + (i / 16) as f32 / 32.;
            c.text(
                &text.resolve(&layout).unwrap(),
                Point::new(x, y),
                Color::linear(1.5, 0.2, 0.4, 0.37 + (i % 16) as f32 * 0.03),
            );
        }
        let extent = [640, 448];
        f.set_grid_budget(u64::MAX);
        f.prepare(&list, &mut text, extent, 1.)?;
        let expected = render_linear(&mut gpu, &mut reference, &f)?;
        let actual = render_linear(&mut gpu, &mut candidate, &f)?;
        assert!(
            candidate.work.stamp.glyphs,
            "{label}: {} isolated of {}, {} rasters",
            candidate.work.batches[0].count,
            f.tile_count(),
            f.raster_count()
        );
        compare_reference(&f, None, &expected, &actual, 521);
        let mut independent = Frame2d::default();

        let mut experiment = Overlay::new(&gpu)?;
        for mode in [
            render2d_gpu::AxisMode::Cell,
            render2d_gpu::AxisMode::Rows,
            render2d_gpu::AxisMode::Packed,
        ] {
            independent.set_axis_mode(mode);
            independent.prepare(&list, &mut text, extent, 1.)?;
            experiment.options = Options::default();
            let image = render_linear(&mut gpu, &mut experiment, &independent)?;
            eprintln!("{label} {mode:?} {:?}", experiment.work.axis);
            assert!(experiment.work.axis.images > 0);
            compare_reference(&independent, None, &expected, &image, 521);
        }
        independent.set_grid_budget(0);
        independent.prepare(&list, &mut text, extent, 1.)?;
        let fallback = render_linear(&mut gpu, &mut experiment, &independent)?;
        assert_eq!(experiment.work.axis.images, 0);
        assert!(fallback == render_linear(&mut gpu, &mut reference, &independent)?);
        assert!(actual == render_linear(&mut gpu, &mut candidate, &f)?);
        assert_eq!(candidate.work().0, 0);
        if label == "鬱" {
            // 跨带行按连续引用总数检查，去重前超过 32 项时必须整行回退。
            let items: &[[f32; 12]] = bytemuck::cast_slice(f.instances());
            let data: &[u32] = bytemuck::cast_slice(f.outlines());
            let table = items[0][9].to_bits() as usize;
            let bands = items[0][10] as usize;
            let height = items[0][3];
            let phase = (items[0][1] * 4.).fract();
            let band =
                |y: f32| (((y - phase) * 0.25 / height * bands as f32) as usize).min(bands - 1);
            assert!(
                (0..=(height * 4.).ceil() as usize).any(|i| {
                    data[table + 2 * band(i as f32 + 1.) + 1] - data[table + 2 * band(i as f32)]
                        > 32
                }),
                "{:?} {:?}",
                items[0],
                &data[table..table + 2 * bands]
            );
        }
        // O8 的紧凑交点表和重建值现在可共同放入旧交点表的预算。
        if label == "O8" {
            let budget = f.grid_dispatch().2;
            f.set_grid_budget(budget);
            f.prepare(&list, &mut text, extent, 1.)?;
            assert!(render_linear(&mut gpu, &mut candidate, &f)? == actual);
            let plan = &candidate.work.stamp;
            assert!(plan.glyphs && u64::from(plan.base) * 4 + plan.bytes <= budget);
            assert_eq!(u64::from(plan.base) * 8, budget);
        }
        f.set_grid_budget(0);
        f.prepare(&list, &mut text, extent, 1.)?;
        let fallback = render_linear(&mut gpu, &mut candidate, &f)?;
        assert!(!candidate.work.stamp.glyphs);
        assert!(fallback == expected);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_hdr_and_mixed_reuse() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut over = Overlay::new(&gpu)?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut f = Frame2d::default();
    for v in [1., 60000., 65504.] {
        let mut list = DrawList::new();
        list.canvas(Rect::new(0., 0., 32., 32.))
            .fill_rect(Rect::new(8.5, 4., 16., 24.), Color::linear(v, 0., 0., 1.));
        f.prepare(&list, &mut text, [32, 32], 1.)?;
        let px = render_linear(&mut gpu, &mut over, &f)?;
        let red: Vec<_> = px
            .chunks_exact(8)
            .map(|p| half::f16::from_le_bytes([p[0], p[1]]).to_f32())
            .collect();
        assert!(red.iter().all(|v| v.is_finite()));
        assert!(red[16 * 32 + 7] < 0.);
        assert!(red[16 * 32 + 9] >= v);
    }
    over.options = Options {
        glyph_enabled: true,
        ..Default::default()
    };
    let mut full = Overlay::new(&gpu)?;
    full.options = over.options;
    f.set_cache_enabled(true);
    let layout = text.layout(
        "O",
        64.,
        TextStyle {
            font_size: 20.,
            line_height: 26.,
            ..Default::default()
        },
    )?;
    for (step, rect) in [None, Some(0.5), Some(0.7), Some(0.7)]
        .into_iter()
        .enumerate()
    {
        let mut list = DrawList::new();
        let mut canvas = list.canvas(Rect::new(0., 0., 640., 448.));
        for i in 0..128 {
            canvas.text(
                &text.resolve(&layout).unwrap(),
                Point::new(
                    6. + (i % 16) as f32 * 39. + (i % 16) as f32 / 64.,
                    5. + (i / 16) as f32 * 48. + (i / 16) as f32 / 64.,
                ),
                if step == 3 && i == 41 {
                    Color::linear(0.2, 0.4, 0.5, 0.7)
                } else {
                    Color::WHITE
                },
            );
        }
        if let Some(a) = rect {
            canvas.fill_rect(Rect::new(7., 7., 2., 2.), Color::linear(1., 0., 0., a));
        }
        f.prepare(&list, &mut text, [640, 448], 1.)?;
        if step == 0 {
            f.set_grid_budget(0);
        }
        let px = render_linear(&mut gpu, &mut over, &f)?;
        full.discard();
        assert!(px == render_linear(&mut gpu, &mut full, &f)?);
        assert!(full.work.stamp.glyphs);
        if step == 0 {
            f.set_grid_budget(u64::MAX);
        }
        if step == 1 {
            assert_eq!(over.work.batches[0].count, 511);
            assert_eq!(
                over.work.batches[2],
                render2d_gpu::Dispatch {
                    kernel: Kernel::Jump,
                    count: 1,
                    start: 511
                }
            );
        }
        if step >= 2 {
            // 扫描表变更使完整前景失效，完全相同的快照仍然复用。
            assert_eq!(over.work().0, f.tile_count());
        }
        assert!(px == render_linear(&mut gpu, &mut over, &f)?);
        assert_eq!(over.work().0, 0);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_close_edges_replay() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::default();
    let mut frame = Frame2d::default();
    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(0., 0., 32., 32.));
    for i in 0..6 {
        c.parallelogram(
            Point::new(4.375, 1.25 + i as f32 / 1024.),
            Point::new(24., 23.),
            Point::new(-4., 4.),
            Color::linear(0.2, 0.6, 1., 0.17),
        );
    }
    frame.prepare(&list, &mut text, [32, 32], 1.)?;
    let expected = render_linear(&mut gpu, &mut overlay, &frame)?;
    let actual = render_linear(&mut gpu, &mut overlay, &frame)?;
    assert_eq!(overlay.work.batches[2].kernel, Kernel::Jump);
    assert!(actual == expected);
    Ok(())
}

// 独立参考：用凸多边形裁剪和面积上的 source-over 递推，不构造扫描线事件。
type Vertex64 = [f64; 2];
fn polygon_integral(poly: &[Vertex64], layers: &[([Vertex64; 4], [f64; 4])]) -> [f64; 3] {
    let Some(((quad, color), rest)) = layers.split_last() else {
        return [0.; 3];
    };
    let behind = polygon_integral(poly, rest);
    let mut cut = poly.to_vec();
    let side = |a: Vertex64, b: Vertex64, p: Vertex64| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    let sign = side(quad[0], quad[1], quad[3]).signum();
    for i in 0..4 {
        let dist = |p| sign * side(quad[i], quad[(i + 1) % 4], p);
        let mut prev = *cut.last().unwrap();
        let mut next = Vec::new();
        for &q in &cut {
            let a = dist(prev);
            let b = dist(q);
            if (a < 0.) != (b < 0.) {
                next.push(std::array::from_fn(|k| {
                    prev[k] + (q[k] - prev[k]) * a / (a - b)
                }));
            }
            if b >= 0. {
                next.push(q);
            }
            prev = q;
        }
        if next.len() < 3 {
            return behind;
        }
        cut = next;
    }
    let area = cut[1..]
        .windows(2)
        .map(|ab| side(cut[0], ab[0], ab[1]))
        .sum::<f64>()
        .abs()
        * 0.5;
    let covered = polygon_integral(&cut, rest);
    std::array::from_fn(|k| behind[k] + area * color[k] - color[3] * covered[k])
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_sweep() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::default();
    let mut frame = Frame2d::default();
    let extent = [32, 32];
    for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
        frame.set_filter(filter);
        for (step, long) in [
            (0., false),
            (1. / 1024., false),
            (1. / 16., false),
            (1. / 1024., true),
        ] {
            let mut list = DrawList::new();
            let clip = Rect::new(3.125, 2.375, 25.25, 26.);
            let mut c = list.canvas(clip);
            if long {
                // 取 4K crossing 的中心长边，整像素平移到测试窗口。
                for i in 0..6 {
                    c.parallelogram(
                        Point::new(-79.625, -79.75 + step * i as f32),
                        Point::new(192., 190.),
                        Point::new(-8., 8.),
                        Color::linear(0.03, 0.2, 0.75, 0.63).opacity(0.28),
                    );
                }
            } else {
                c.fill_rect(
                    Rect::new(2., 3.5, 25.75, 25.),
                    Color::linear(0.3, 0.5, 0.1, 0.43),
                );
                for i in 0..6 {
                    let color = Color::linear(
                        0.2 * i as f32,
                        0.6,
                        1.5 - i as f32 * 0.2,
                        0.2 + 0.12 * i as f32,
                    );
                    let y = 4.25 + step * i as f32;
                    if i == 5 {
                        c.parallelogram(
                            Point::new(3., 26.),
                            Point::new(25., -22.),
                            Point::new(-3., -3.),
                            color,
                        );
                    } else if i == 3 {
                        c.parallelogram(
                            Point::new(5.375, y),
                            Point::new(-3., 3.),
                            Point::new(23., 21.),
                            color,
                        );
                    } else {
                        c.parallelogram(
                            Point::new(5.375, y),
                            Point::new(23., 21.),
                            Point::new(-3., 3.),
                            color,
                        );
                    }
                }
            }
            frame.prepare(&list, &mut text, extent, 1.)?;
            let pixels = render_linear(&mut gpu, &mut overlay, &frame)?;
            if filter == ReconstructionFilter::Mitchell {
                assert_eq!(overlay.work.batches[2].kernel, render2d_gpu::Kernel::Jump);
            }
            // 参考取自原始绘制列表，事件扫描已把 GPU 实例替换为跳变表。
            let layers: Vec<_> = list
                .shapes()
                .iter()
                .map(|s| {
                    let [r, g, b, a] = s.color.to_array().map(f64::from);
                    let [o, du, dv] = s.basis.unwrap_or([
                        Point::new(s.rect.x, s.rect.y),
                        Point::new(s.rect.width, 0.),
                        Point::new(0., s.rect.height),
                    ]);
                    let [x, y] = [o.x, o.y].map(f64::from);
                    let u = [du.x, du.y].map(f64::from);
                    let v = [dv.x, dv.y].map(f64::from);
                    (
                        [
                            [x, y],
                            [x + u[0], y + u[1]],
                            [x + u[0] + v[0], y + u[1] + v[1]],
                            [x + v[0], y + v[1]],
                        ],
                        [r, g, b, a],
                    )
                })
                .collect();
            let weights = [3925., 3067., 1813., 667., 41., -153., -119., -25.];
            let weight = |i: usize| {
                if filter == ReconstructionFilter::Box {
                    if (6..10).contains(&i) { 0.25 } else { 0. }
                } else {
                    weights[7usize.saturating_sub(i).max(i.saturating_sub(8))] / 18432.
                }
            };
            let mut peak = 0f64;
            let mut sum = 0.;
            let mut n = 0;
            let mut cells = vec![[0.; 3]; 128 * 128];
            for y in 0..128 {
                for x in 0..128 {
                    let l = x as f64 * 0.25;
                    let t = y as f64 * 0.25;
                    let r = (l + 0.25).min(28.375);
                    let b = (t + 0.25).min(28.375);
                    let l = l.max(3.125);
                    let t = t.max(2.375);
                    if l < r && t < b {
                        cells[y * 128 + x] =
                            polygon_integral(&[[l, t], [r, t], [r, b], [l, b]], &layers);
                    }
                }
            }
            for (i, pixel) in pixels.chunks_exact(8).enumerate() {
                let mut reference = [0.; 3];
                for y in 0..16 {
                    for x in 0..16 {
                        let pos = |a: usize, k: usize| (a * 4 + k).saturating_sub(6).min(127);
                        let value = cells[pos(i / 32, y) * 128 + pos(i % 32, x)];
                        for k in 0..3 {
                            reference[k] += 16. * weight(x) * weight(y) * value[k];
                        }
                    }
                }
                for k in 0..3 {
                    let actual =
                        half::f16::from_le_bytes([pixel[2 * k], pixel[2 * k + 1]]).to_f64();
                    let err = (actual - reference[k]).abs();
                    assert!(err.is_finite());
                    peak = peak.max(err);
                    sum += err * err;
                    n += 1;
                }
            }
            let rms = (sum / n as f64).sqrt();
            eprintln!("sweep {filter:?} long={long} step={step} peak={peak} rms={rms}");
            assert!(peak < 0.002 && rms < 0.0003);
        }
        // 重合的同色图层等价于按透射率连乘归约的单层。
        for count in [17, 33] {
            let mut list = DrawList::new();
            let mut c = list.canvas(Rect::new(0., 0., 32., 32.));
            for _ in 0..count {
                c.parallelogram(
                    Point::new(2.25, 1.5),
                    Point::new(24., 22.),
                    Point::new(-2., 2.),
                    Color::linear(0.2, 0.5, 1., 0.25),
                );
            }
            frame.prepare(&list, &mut text, extent, 1.)?;
            let legacy = render_linear(&mut gpu, &mut overlay, &frame)?;
            list.clear();
            list.canvas(Rect::new(0., 0., 32., 32.)).parallelogram(
                Point::new(2.25, 1.5),
                Point::new(24., 22.),
                Point::new(-2., 2.),
                Color::linear(0.2, 0.5, 1., 1. - 0.75f32.powi(count)),
            );
            frame.prepare(&list, &mut text, extent, 1.)?;
            let actual = render_linear(&mut gpu, &mut overlay, &frame)?;
            for (a, b) in legacy.chunks_exact(2).zip(actual.chunks_exact(2)) {
                let value = |p: &[u8]| half::f16::from_le_bytes([p[0], p[1]]).to_f32();
                assert!((value(a) - value(b)).abs() < 0.002);
            }
        }
    }
    Ok(())
}

// 在 x 上密集分层，y 上按真实端点逐段合成，与 GPU 的包含链及成对交集公式独立。
#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_deep_masks() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::default();
    let mut frame = Frame2d::default();
    for (count, permuted, round) in [
        (17, false, false),
        (40, false, false),
        (40, true, false),
        (40, true, true),
    ] {
        let mut list = DrawList::new();
        let mut c = list.canvas(Rect::new(0., 0., 8., 8.));
        let mut layers = Vec::new();
        for i in 0..count {
            let rank = if permuted { i * 17 % count } else { i };
            let shift = (rank / 2) as f32 / 512.;
            let color = Color::linear(
                (i % 5) as f32 * 0.3,
                0.4,
                (i % 3) as f32 * 0.5,
                0.03 + (i % 7) as f32 * 0.04,
            );
            if round {
                c.rounded_rect(Rect::new(2.375, -4.75 + shift, 18., 18.), 9., color);
            } else {
                c.parallelogram(
                    Point::new(6.375, 0.25 + shift),
                    Point::new(32., 30.),
                    Point::new(-4., 4.),
                    color,
                );
            }
            layers.push((shift as f64, color.to_array().map(f64::from)));
        }
        let mut cells = vec![[0f64; 3]; 32 * 32];
        let mut events = Vec::new();
        const STEPS: usize = 128;
        for col in 0..32 {
            for sample in 0..STEPS {
                let x = (col as f64 + (sample as f64 + 0.5) / STEPS as f64) * 0.25;
                if x < 2.375 {
                    continue;
                }
                let (low, high) = if round {
                    let dy = (81. - (x - 11.375).powi(2)).sqrt();
                    (4.25 - dy, 4.25 + dy)
                } else {
                    let dx = x - 6.375;
                    (
                        0.25 + (-dx).max(dx * 30. / 32.),
                        4.25 + (x - 2.375) * 30. / 32.,
                    )
                };
                events.clear();
                for (i, (dy, _)) in layers.iter().enumerate() {
                    events.push((low + dy, i));
                    events.push((high + dy, i));
                }
                events.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut mask = 0u64;
                for pair in events.windows(2) {
                    mask ^= 1 << pair[0].1;
                    let a = pair[0].0.max(0.);
                    let b = pair[1].0.min(8.);
                    if a >= b || mask == 0 {
                        continue;
                    }
                    let mut rgb = [0.; 3];
                    let mut bits = mask;
                    while bits != 0 {
                        let (_, color) = layers[bits.trailing_zeros() as usize];
                        bits &= bits - 1;
                        for k in 0..3 {
                            rgb[k] = color[k] + (1. - color[3]) * rgb[k];
                        }
                    }
                    for row in (a * 4.) as usize..(b * 4.).ceil() as usize {
                        let length = (b * 4.).min(row as f64 + 1.) - (a * 4.).max(row as f64);
                        for k in 0..3 {
                            cells[row * 32 + col][k] += length * rgb[k] / STEPS as f64;
                        }
                    }
                }
            }
        }
        for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
            frame.set_filter(filter);
            frame.prepare(&list, &mut text, [8, 8], 1.)?;
            let data = render_linear(&mut gpu, &mut overlay, &frame)?;
            let weights = [3925., 3067., 1813., 667., 41., -153., -119., -25.];
            let weight = |i: usize| {
                if filter == ReconstructionFilter::Box {
                    if (6..10).contains(&i) { 0.25 } else { 0. }
                } else {
                    weights[7usize.saturating_sub(i).max(i.saturating_sub(8))] / 18432.
                }
            };
            let mut peak = 0f64;
            for (i, pixel) in data.chunks_exact(8).enumerate() {
                let mut expected = [0.; 3];
                for y in 0..16 {
                    for x in 0..16 {
                        let pos = |a: usize, k: usize| (a * 4 + k).saturating_sub(6).min(31);
                        let value = cells[pos(i / 8, y) * 32 + pos(i % 8, x)];
                        for k in 0..3 {
                            expected[k] += weight(x) * weight(y) * value[k];
                        }
                    }
                }
                for k in 0..3 {
                    let actual =
                        half::f16::from_le_bytes([pixel[2 * k], pixel[2 * k + 1]]).to_f64();
                    let err = (actual - expected[k]).abs();
                    assert!(err.is_finite());
                    peak = peak.max(err);
                }
            }
            eprintln!(
                "jump layers={count} permuted={permuted} round={round} {filter:?} peak={peak}"
            );
            assert!(peak < 0.002);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_parallel_bands() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::default();
    let mut frame = Frame2d::default();

    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(4., 4., 0.25, 0.25));
    let color = Color::linear(0.03, 0.2, 0.75, 0.63).opacity(0.8);
    for i in 0..20 {
        for j in 0..2 {
            c.parallelogram(
                Point::new(4., 4. + i as f32 / 128. + j as f32 / 4096.),
                Point::new(0.25, 0.09375),
                Point::new(0., (8. + j as f32) / 2048.),
                color,
            );
        }
    }
    // 每对重叠 15/4096，组间互不相交。全部落在像素左上角同一子格内。
    let [_, _, blue, alpha] = color.to_array().map(f64::from);
    let energy = blue * 0.25 * 20. * (17. / 2048. - alpha * 15. / 4096.);
    for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
        frame.set_filter(filter);
        frame.prepare(&list, &mut text, [8, 8], 1.)?;
        let expected = if filter == ReconstructionFilter::Box {
            energy
        } else {
            energy * 16. * (3067f64 / 18432.).powi(2)
        };
        assert_eq!(frame.jump_stats().unwrap().reduced, 2);
        let data = render_linear(&mut gpu, &mut overlay, &frame)?;
        let i = (4 * 8 + 4) * 8 + 4;
        let blue = half::f16::from_le_bytes([data[i], data[i + 1]]).to_f64();
        assert!((blue - expected).abs() < 0.00001);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_jump_curves() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::default();
    let mut frame = Frame2d::default();

    use render2d::OutlineSegment::*;
    let mut list = DrawList::new();
    let mut canvas = list.canvas(Rect::new(1.125, 1.375, 29.25, 22.5));
    let red = Color::linear(1., 0., 0., 0.75);
    let green = Color::linear(0., 1., 0., 0.375);
    let blue = Color::linear(0., 0., 1., 0.625);
    canvas.fill_path(
        &[
            Quadratic([[3., 0.], [3., 12.], [30., 24.]]),
            Line([[30., 24.], [0., 24.]]),
            Line([[0., 24.], [0., 0.]]),
            Line([[0., 0.], [3., 0.]]),
        ],
        red,
    );
    canvas.fill_path(
        &[
            Cubic([[29., 0.], [29., 8.], [29., 16.], [2., 24.]]),
            Line([[2., 24.], [0., 24.]]),
            Line([[0., 24.], [0., 0.]]),
            Line([[0., 0.], [29., 0.]]),
        ],
        green,
    );
    canvas.rounded_rect(Rect::new(6.25, 2.25, 20., 20.), 10., blue);
    // 独立参考。逐条水平线直接从原方程求区间，用容斥展开三层预乘颜色。
    let mut cells = vec![[0f64; 3]; 128 * 128];
    const STRATA: usize = 512;
    for row in 0..128 {
        for j in 0..STRATA {
            let y = (row as f64 + (j as f64 + 0.5) / STRATA as f64) * 0.25;
            if !(1.375..23.875).contains(&y) {
                continue;
            }
            let t = y / 24.;
            let r = 3. + 27. * t * t;
            let g = 29. - 27. * t * t * t;
            let d = (100. - (y - 12.25).powi(2)).max(0.).sqrt();
            for col in 0..128 {
                let l = (col as f64 * 0.25).max(1.125);
                let h = (col as f64 * 0.25 + 0.25).min(30.375);
                let len = |x: f64| (x.min(h) - l).max(0.);
                let blue_len = |x: f64| (h.min(x).min(16.25 + d) - l.max(16.25 - d)).max(0.);
                let visible = |x: f64| len(x) - 0.625 * blue_len(x);
                let rgb = [
                    0.75 * (visible(r) - 0.375 * visible(r.min(g))),
                    0.375 * visible(g),
                    0.625 * blue_len(h),
                ];
                for (dst, v) in cells[row * 128 + col].iter_mut().zip(rgb) {
                    *dst += v * 4. / STRATA as f64;
                }
            }
        }
    }
    for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
        frame.set_filter(filter);
        frame.prepare(&list, &mut text, [32, 32], 1.)?;
        let stats = frame.jump_stats().unwrap();
        assert!(stats.swaps >= 3, "{stats:?}");
        let data = render_linear(&mut gpu, &mut overlay, &frame)?;
        let weights = [3925., 3067., 1813., 667., 41., -153., -119., -25.];
        let weight = |i: usize| {
            if filter == ReconstructionFilter::Box {
                if (6..10).contains(&i) { 0.25 } else { 0. }
            } else {
                weights[7usize.saturating_sub(i).max(i.saturating_sub(8))] / 18432.
            }
        };
        let mut peak = 0f64;
        for (i, pixel) in data.chunks_exact(8).enumerate() {
            let mut expected = [0.; 3];
            for y in 0..16 {
                for x in 0..16 {
                    let pos = |a: usize, k: usize| (a * 4 + k).saturating_sub(6).min(127);
                    let value = cells[pos(i / 32, y) * 128 + pos(i % 32, x)];
                    for k in 0..3 {
                        expected[k] += weight(x) * weight(y) * value[k];
                    }
                }
            }
            for k in 0..3 {
                let actual = half::f16::from_le_bytes([pixel[2 * k], pixel[2 * k + 1]]).to_f64();
                let err = (actual - expected[k]).abs();
                assert!(
                    err < 0.001,
                    "i={i} k={k} {actual} vs {expected:?} {stats:?}"
                );
                peak = peak.max(err);
            }
        }
        eprintln!("mixed {filter:?} {peak} {stats:?}");
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_jump_direct() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::default();
    let mut frame = Frame2d::default();

    for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
        frame.set_filter(filter);
        let mut reference = Vec::new();
        for direct in [false, true] {
            let mut list = DrawList::new();
            let mut c = list.canvas(Rect::new(0.125, 0.25, 95., 62.5));
            let outer = Rect::new(0., 0., 48.5, 57.25);
            c.rounded_rect(outer, 6., Color::linear(1., 0.2, 0., 1.));
            // 前景落在不透明填充上，跳变 alpha 为零且红色分量为负。
            c.border(outer, 6., 1.375, Color::linear(0., 0.5, 0.8, 0.75));
            c.fill_rect(
                Rect::new(53., 2., 30., 37.),
                Color::linear(0.3, 0.5, 0.1, 0.6),
            );
            c.fill_rect(
                Rect::new(54., 3., 24., 32.),
                Color::linear(0.9, 0., 0.2, 0.2),
            );
            c.fill_rect(
                Rect::new(56., 5., 15., 26.),
                Color::linear(0., 0.9, 0.1, 0.7),
            );
            // 将无关矩形写成等价四边形，强制全帧走通用扫描。
            if direct {
                c.fill_rect(Rect::new(88., 16., 4., 10.), Color::WHITE);
            } else {
                c.parallelogram(
                    Point::new(88., 16.),
                    Point::new(4., 0.),
                    Point::new(0., 10.),
                    Color::WHITE,
                );
            }
            frame.prepare(&list, &mut text, [96, 64], 1.)?;
            assert_eq!(frame.jump_stats().unwrap().direct_refs > 0, direct);
            let data = render_linear(&mut gpu, &mut overlay, &frame)?;
            if !direct {
                reference = data;
                continue;
            }
            let mut peak = 0f32;
            for (x, y) in data
                .as_chunks::<2>()
                .0
                .iter()
                .zip(reference.as_chunks::<2>().0)
            {
                let err = (half::f16::from_le_bytes(*x).to_f32()
                    - half::f16::from_le_bytes(*y).to_f32())
                .abs();
                assert!(err.is_finite());
                peak = peak.max(err);
            }
            eprintln!("direct {filter:?} peak={peak}");
            assert!(peak < 0.0015);
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_jump_local() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    overlay.options = Options::RECOMMENDED;
    let mut frame = Frame2d::default();
    frame.set_axis_mode(render2d_gpu::AxisMode::Packed);
    let layout = text.layout(
        "O",
        80.,
        TextStyle {
            font_size: 18.,
            line_height: 22.,
            wrap: false,
            ..Default::default()
        },
    )?;
    for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
        frame.set_filter(filter);
        for separate_clip in [false, true] {
            for phase in [None, Some(0.0), Some(0.375)] {
                let mut list = DrawList::new();
                let screen = Rect::new(0., 0., 528., 272.);
                let mut c = list.canvas(screen);
                let line = text.resolve(&layout).unwrap();
                for i in 0..128 {
                    c.text(
                        &line,
                        Point::new(
                            8.25 + (i % 16) as f32 * 32. + i as f32 / 256.,
                            4.5 + (i / 16) as f32 * 32.,
                        ),
                        Color::WHITE,
                    );
                }
                let rect = Rect::new(14.125, 9.5, 5., 27.);
                let clip = if separate_clip {
                    Rect::new(15.25, 10., 20., 13.)
                } else {
                    screen
                };
                list.canvas(clip)
                    .fill_rect(rect, Color::linear(0.1, 0.5, 0.9, 0.65));
                if let Some(dx) = phase {
                    use render2d::OutlineSegment::{Cubic, Line};
                    let x = 14. + dx;
                    list.canvas(clip).fill_path_with_rule(
                        &[
                            Cubic([[x, 10.], [x + 6., 9.], [x - 3., 20.], [x + 4., 21.]]),
                            Line([[x + 4., 21.], [x, 21.]]),
                            Line([[x, 21.], [x, 10.]]),
                            Line([[x + 1., 15.], [x + 2., 15.]]),
                            Line([[x + 2., 15.], [x + 1., 17.]]),
                            Line([[x + 1., 17.], [x + 1., 15.]]),
                        ],
                        render2d::FillRule::EvenOdd,
                        Color::linear(1.4, 0.1, 0.3, 0.75),
                    );
                }
                frame.prepare(&list, &mut text, [528, 272], 1.)?;
                let stats = frame.jump_stats().unwrap();
                assert!(stats.direct_refs > 0 && (1..=6).contains(&stats.local_tiles));
                let actual = render_linear(&mut gpu, &mut overlay, &frame)?;
                if filter == ReconstructionFilter::Mitchell {
                    assert!(overlay.work.axis.images > 0);
                    assert_eq!(overlay.work.batches[2].count, stats.local_tiles as u32);
                }
                // 添加透明四边形，使相同像素通过完整事件扫描生成。
                list.canvas(screen).parallelogram(
                    Point::new(1., 1.),
                    Point::new(2., 0.),
                    Point::new(0., 2.),
                    Color::TRANSPARENT,
                );
                frame.prepare(&list, &mut text, [528, 272], 1.)?;
                let full = frame.jump_stats().unwrap();
                assert!(full.direct_refs == 0 && full.edges > 10 * stats.edges);
                let reference = render_linear(&mut gpu, &mut overlay, &frame)?;
                let mut peak = 0f32;
                let mut squares = 0f64;
                let mut at = 0;
                let mut channel = 0;
                assert_eq!(actual.len(), reference.len());
                for (x, y) in actual
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(reference.as_chunks::<2>().0)
                {
                    let err = (half::f16::from_le_bytes(*x).to_f32()
                        - half::f16::from_le_bytes(*y).to_f32())
                    .abs();
                    assert!(err.is_finite());
                    if err > peak {
                        peak = err;
                        at = channel;
                    }
                    squares += f64::from(err).powi(2);
                    channel += 1;
                }
                eprintln!(
                    "local {filter:?} separate_clip={separate_clip} phase={phase:?} peak={peak} sample={at} rms={}",
                    (squares / channel as f64).sqrt()
                );
                assert!(peak < 0.0015);
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_device_bins() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    let mut frame = Frame2d::default();
    for (kind, width, height) in [
        (0, 1021, 509),
        (1, 515, 127),
        (2, 577, 320),
        (3, 321, 97),
        (4, 319, 191),
        (5, 1024, 128),
        (6, 1024, 80),
        // 超过 256 组前缀与一次 dispatch 的 x 维上限，下一帧缩回小视口。
        (7, 4097, 4097),
        (0, 113, 79),
    ] {
        let mut list = DrawList::new();
        let w = width as f32;
        let h = height as f32;
        let mut c = list.canvas(Rect::new(0., 0., w, h));
        for i in 0..match kind {
            1 => 512,
            7 => 257,
            _ => 200,
        } {
            let x = (i * 131 % width) as f32;
            let y = (i * 43 % height) as f32;
            let t = i as f32;
            match kind {
                0 => c.fill_rect(
                    Rect::new(x + 0.125, y + 0.03125, w * 0.42, 25.33),
                    Color::linear(0.7, 0.55, 0.3, 0.19),
                ),
                1 => c.fill_rect(
                    Rect::new(4. + t / 2048., 2. + t / 8192., w - 11., h - 9.),
                    Color::linear(1., 0.3, 0.2, 1. / 8192.),
                ),
                2 => c.rounded_rect(
                    Rect::new(x * 0.1, y * 0.1, 21.5, 21.5),
                    10.75,
                    Color::linear(0.7, 0.1, 0.25, 0.12),
                ),
                3 => c.fill_rect(
                    Rect::new(2. + x * 0.34, y * 0.2 + 0.125, 130.3125, 68.75),
                    Color::linear(if i % 2 == 0 { 60000. } else { 0.1 }, 0.001, 1., 0.06),
                ),
                5 => c.fill_rect(
                    Rect::new(x * 0.45 + 0.00001 * t, y * 0.4, 370.3125, 64.7777),
                    Color::linear(1., 0.4, 0.05, 0.071),
                ),
                6 => c.fill_rect(
                    Rect::new(15.25 + t * 4.125, 2.63 + t / 1024., 1.5, 67.078),
                    Color::linear(60000., 0.1, 1., 0.9),
                ),
                7 => c.fill_rect(
                    Rect::new(0.25 + t * 16., 0.125, 18.5, h - 0.25),
                    Color::linear(0.5, 0.2, 0.1, 0.6),
                ),
                _ => c.fill_rect(Rect::new(x, y, 33., 19.), Color::linear(0., 0., 0., 1e-12)),
            }
        }
        let mut images = Vec::new();
        for enabled in [false, true] {
            frame.set_device_bins(enabled);
            frame.prepare(
                &list,
                &mut text,
                [width, height],
                if kind == 6 { 1.125 } else { 1. },
            )?;
            assert_eq!(frame.device_bin_bytes() > 0, enabled);
            if kind == 7 {
                assert!(frame.tile_count() > 65536);
            }
            images.push(render_clear(&mut gpu, &mut overlay, &frame, 0.)?);
        }
        let mut max = [0f32; 4];
        let mut sq = [0f64; 4];
        let mut changed = [0usize; 4];
        for (i, (a, b)) in images[0]
            .chunks_exact(2)
            .zip(images[1].chunks_exact(2))
            .enumerate()
        {
            let decode = |x: &[u8]| half::f16::from_le_bytes([x[0], x[1]]).to_f32();
            let diff = (decode(a) - decode(b)).abs();
            assert!(diff.is_finite());
            let k = i % 4;
            max[k] = max[k].max(diff);
            sq[k] += f64::from(diff).powi(2);
            changed[k] += usize::from(diff != 0.);
        }
        eprintln!(
            "case {kind} {width} max={max:?} rms={:?} changed={changed:?}",
            sq.map(|x| (x / (width * height) as f64).sqrt())
        );
        assert_eq!(max, [0.; 4]);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_rect_bins() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    let mut frame = Frame2d::default();
    frame.set_device_bins(true);
    let extent = [193, 97];
    for scene in 0..7 {
        let mut list = DrawList::new();
        let screen = Rect::new(0., 0., 130., 66.);
        if scene == 1 {
            list.canvas(screen)
                .fill_rect(screen, Color::linear(0.23, 0.4, 0.1, 1.));
        }
        let clip = if scene == 2 {
            Rect::new(1.125, 1.15, 126., 61.)
        } else {
            screen
        };
        let mut c = list.canvas(clip);
        if scene == 6 {
            // 单块超过 4096 层，各子区仍有界。交错画序使掩码跨越多个 128 项分组。
            for i in 0..6144 {
                let x = if i & 1 == 0 { 2. } else { 8. };
                let y = if i & 2 == 0 { 2. } else { 8. };
                c.fill_rect(
                    Rect::new(x, y, 0.75, 0.75),
                    Color::linear((i % 7) as f32 / 7., 0.1, 0.4, 0.01),
                );
            }
        }
        for i in 0..if scene == 6 { 0 } else { 1800 } {
            let x = ((i * 227) % 1073) as f32 * 0.12;
            let y = ((i * 127) % 503) as f32 * 0.13;
            let alpha = if i % 3 == 0 { 0.6 } else { 0.113 };
            c.fill_rect(
                Rect::new(x, y, 1.42, 1.21),
                Color::linear((i % 17) as f32 / 17., 0.1, 0.8, alpha),
            );
        }
        if scene == 2 {
            c.rounded_rect(
                Rect::new(43.5, 12.3, 21., 21.),
                9.,
                Color::linear(0.2, 0.7, 1., 0.7),
            );
            for i in 0..33 {
                c.fill_rect(
                    Rect::new(22. + i as f32 * 0.001, 33., 2., 1.9),
                    Color::linear(0.91, 0.02, 0.9, 0.11),
                );
            }
        }
        if scene == 4 {
            // 跨 32 位掩码与 128 线程分组，交替使用相交和分离矩形。
            // 右边落在子格内部，漏切会污染相邻样本。
            for i in 0..257 {
                let dx = (i % 2) as f32 * 0.0625;
                let dy = (i % 3) as f32 * 0.03125;
                c.fill_rect(
                    Rect::new(36.125 + dx, 20.5 + dy, 1.46, 2.015625),
                    Color::linear((i % 5) as f32 / 5., 0.75, 0.1, 0.02),
                );
            }
        }
        if scene == 5 {
            // 穿过四象限的共享支撑域，并覆盖视口右下角的残块。
            for i in 0..256 {
                let color = Color::linear(0.3, (i % 7) as f32 / 7., 0.1, 0.03);
                c.fill_rect(Rect::new(58.1, 36.1, 2.8, 2.8), color);
                c.fill_rect(Rect::new(127.5, 63.5, 2., 2.), color);
            }
        }
        if scene == 3 {
            c.fill_rect(screen, Color::linear(60000., 0., 0., 0.125));
        }
        frame.set_rect_bins(false);
        frame.prepare(&list, &mut text, extent, 1.5)?;
        let reference = render_clear(&mut gpu, &mut overlay, &frame, 0.)?;
        frame.set_rect_bins(true);
        frame.prepare(&list, &mut text, extent, 1.5)?;
        let stats = frame.jump_stats().unwrap();
        assert_eq!(stats.rect_tiles > 0, scene != 3, "{stats:?}");
        assert_eq!(stats.split_tiles > 0, scene >= 4, "{stats:?}");
        if scene == 0 || scene == 4 || scene == 6 {
            assert_eq!(stats.edges, 0, "{stats:?}");
        }
        if scene == 2 {
            assert!(stats.edges > 66, "{stats:?}");
        }
        let actual = render_clear(&mut gpu, &mut overlay, &frame, 0.)?;
        let mut max = 0f32;
        let mut square = 0f64;
        for (a, b) in reference.chunks_exact(2).zip(actual.chunks_exact(2)) {
            let decode = |x: &[u8]| half::f16::from_le_bytes([x[0], x[1]]).to_f32();
            let delta = (decode(a) - decode(b)).abs();
            assert!(delta.is_finite());
            max = max.max(delta);
            square += f64::from(delta).powi(2);
        }
        let rms = (square / (reference.len() / 2) as f64).sqrt();
        eprintln!("rect scene={scene} {stats:?} max={max} rms={rms}");
        assert!(max <= 0.001 && rms < 0.00005);
    }
    Ok(())
}

#[test]
#[ignore = "requires a Vulkan RT adapter and validation layers"]
fn overlay_scan_bands() -> TestResult<()> {
    let mut gpu = Gpu::new(None, true, false, Default::default())?;
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut overlay = Overlay::new(&gpu)?;
    let mut frame = Frame2d::default();
    let extent = [401, 1027];
    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(0., 0., 401., 1027.));
    // 穿过多条带的长边、局部相交短边、圆弧和独立的密集矩形前缀。
    c.parallelogram(
        Point::new(-5., -2.),
        Point::new(26., 1.),
        Point::new(270., 1031.),
        Color::linear(0.8, 0.1, 0.5, 0.5),
    );
    for i in 0..3200 {
        c.parallelogram(
            Point::new((i * 137 % 331) as f32, (i * 419 % 1027) as f32 + 0.25),
            Point::new(9.25, 3.5),
            Point::new(-2.5, 6.25),
            Color::linear(0.1, (i % 7) as f32 / 7., 0.7, 0.65),
        );
    }
    for i in 0..64 {
        c.rounded_rect(
            Rect::new(330., i as f32 * 16. - 5., 17., 11.),
            4.,
            Color::linear(0.1, 0.2, 0.3, 0.4),
        );
    }
    for _ in 0..512 {
        c.fill_rect(
            Rect::new(389., 508., 2., 8.),
            Color::linear(0.1, 0.4, 0.3, 0.01),
        );
    }
    frame.set_device_bins(false);
    frame.prepare(&list, &mut text, extent, 1.)?;
    let reference = render_clear(&mut gpu, &mut overlay, &frame, 0.)?;
    frame.set_device_bins(true);
    frame.set_rect_bins(true);
    frame.prepare(&list, &mut text, extent, 1.)?;
    let stats = frame.jump_stats().unwrap();
    assert!(stats.scan_bands > 1 && stats.split_tiles > 0, "{stats:?}");
    let actual = render_clear(&mut gpu, &mut overlay, &frame, 0.)?;
    assert_eq!(actual.len(), reference.len());
    let mut max = 0f32;
    let mut square = 0f64;
    for (a, b) in reference.chunks_exact(2).zip(actual.chunks_exact(2)) {
        let decode = |x: &[u8]| half::f16::from_le_bytes([x[0], x[1]]).to_f32();
        let delta = (decode(a) - decode(b)).abs();
        assert!(delta.is_finite());
        max = max.max(delta);
        square += f64::from(delta).powi(2);
    }
    let rms = (square / (reference.len() / 2) as f64).sqrt();
    eprintln!("bands {stats:?} max={max} rms={rms}");
    assert!(max <= 0.001 && rms < 0.00005);
    Ok(())
}
