//! 离屏计时与窗口抓帧共用同一份绘制列表。
use render2d::{
    Color, DrawList, Point, Rect,
    text::{TextStyle, TextSystem},
};

pub(crate) const SCENES: [&str; 16] = [
    "hud", "layers", "cards", "bars", "text", "large", "tiny", "overdraw", "crossing", "dense",
    "deep", "curves", "shuffled", "diagonal", "comb", "bezier",
];

pub(crate) fn fonts() -> Result<TextSystem> {
    Ok(TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?)
}

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) const SIZE: [u32; 2] = [3840, 2160];

/// 描述与排版在计时外，抓帧和离屏测试按相同顺序读取预建帧。
pub(crate) struct Sequence(Vec<DrawList>);
impl Sequence {
    pub(crate) fn new(name: &str, motion: &str, text: &mut TextSystem) -> Result<Self> {
        let count = match motion {
            "static" => 1,
            "blink" => 2,
            "cursor" => 16,
            "edit" | "tint" | "mixed" | "recolor" if name == "text" => 2,
            "phase" if name == "text" => 1,
            "scroll" if name == "text" => 16,
            _ => {
                return Err(
                    "expected static, blink, cursor or (text only) edit, tint, scroll, mixed, recolor, phase"
                        .into(),
                );
            }
        };
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let mut list = scene(name, text, motion, i)?;
            if (motion == "blink" && i == 1) || motion == "cursor" {
                let x = if motion == "blink" {
                    6.25
                } else {
                    1872.25 + 6. * i as f32
                };
                let y = if motion == "blink" { 3. } else { 1083. };
                list.canvas(Rect::new(0., 0., 3840., 2160.))
                    .fill_rect(Rect::new(x, y, 36., 25.), Color::linear(1., 0.2, 0., 0.7));
            }
            frames.push(list);
        }
        Ok(Self(frames))
    }
    pub(crate) fn frame(&self, index: usize) -> &DrawList {
        let n = self.0.len();
        let i = if n <= 2 {
            index % n
        } else {
            (n - 1).abs_diff(index % (2 * n - 2))
        };
        &self.0[i]
    }
}

fn scene(name: &str, text: &mut TextSystem, motion: &str, step: usize) -> Result<DrawList> {
    let mut list = DrawList::new();
    let mut c = list.canvas(Rect::new(0., 0., 3840., 2160.));
    let blue = Color::linear(0.03, 0.2, 0.75, 0.63);
    match name {
        "hud" | "text" => {
            let layout = text.layout(
                "Aa8 永光渲染 120 fps",
                360.,
                TextStyle {
                    font_size: 20.,
                    line_height: 26.,
                    wrap: false,
                    ..Default::default()
                },
            )?;
            let edited = if motion == "edit" && step == 1 {
                Some(text.layout(
                    "Aa8 永光渲染 128 fps",
                    360.,
                    TextStyle {
                        font_size: 20.,
                        line_height: 26.,
                        wrap: false,
                        ..Default::default()
                    },
                )?)
            } else {
                None
            };
            let alt = edited.as_ref().and_then(|l| text.resolve(l));
            let line = text.resolve(&layout).unwrap();
            let (nx, ny) = if name == "hud" { (1, 8) } else { (16, 72) };
            for row in 0..ny {
                for col in 0..nx {
                    // 同一排版，1152 个不同的子格相位，检查复用未命中开销。
                    let phase = if matches!(motion, "phase" | "mixed" | "recolor") {
                        row * nx + col
                    } else {
                        0
                    };
                    let x = 12.25 + 240. * col as f32 + (phase % 32) as f32 / 128.;
                    let y = 2.375 + 30. * row as f32 + (phase / 32) as f32 / 256.
                        - if motion == "scroll" {
                            step as f32 * 0.75
                        } else {
                            0.
                        };
                    if name == "hud" {
                        c.rounded_rect(Rect::new(x - 6., y, 220., 27.), 6., blue);
                    }
                    let middle = row == ny / 2 && col == nx / 2;
                    let color =
                        if (motion == "recolor" || (middle && motion == "tint")) && step == 1 {
                            blue
                        } else {
                            Color::WHITE
                        };
                    let run = if middle {
                        alt.as_ref().unwrap_or(&line)
                    } else {
                        &line
                    };
                    c.text(run, Point::new(x, y), color);
                }
            }
            if motion == "mixed" {
                c.fill_rect(
                    Rect::new(13., 9., 2., 2.),
                    blue.opacity(if step == 0 { 0.5 } else { 1. }),
                );
            }
        }
        "comb" => {
            // 只污染一个像素中的一个子格。非同形、成对贴近的多条斜边。
            let mut sub = c.clipped(Rect::new(1924., 1080., 0.25, 0.25));
            for i in 0..20 {
                for j in 0..2 {
                    sub.parallelogram(
                        Point::new(1924., 1080. + i as f32 / 128. + j as f32 / 4096.),
                        Point::new(0.25, 0.09375),
                        Point::new(0., (8. + j as f32) / 2048.),
                        blue.opacity(0.8),
                    );
                }
            }
        }
        "diagonal" => {
            c.parallelogram(
                Point::new(16., 8.),
                Point::new(3800., 2140.),
                Point::new(-3., 4.),
                blue,
            );
        }
        "dense" | "deep" | "shuffled" => {
            // 密集边与深层引用分别越过 16 条约束和 32 个引用的边界。
            let n = if name == "dense" { 17 } else { 40 };
            for i in 0..n {
                let rank = if name == "shuffled" { i * 17 % n } else { i };
                c.parallelogram(
                    Point::new(1904.375, 1064.25 + rank as f32 / 2048.),
                    Point::new(32., 30.),
                    Point::new(-4., 4.),
                    Color::linear(0.05 + 0.01 * i as f32, 0.4, 0.8, 0.07),
                );
            }
        }
        "bezier" => {
            use render2d::OutlineSegment::{Cubic, Quadratic};
            // 每组两片交叠的曲线轮廓、一段圆和一束斜线。扰动相位以覆盖不同量化落点。
            for row in 0..9 {
                for col in 0..16 {
                    let x = 120. + 240. * col as f32 + row as f32 / 32.;
                    let y = 120. + 240. * row as f32 + col as f32 / 64.;
                    for mirror in [1., -1.] {
                        let pt = |u: f32, v: f32| [x + mirror * u, y + v];
                        let a = pt(-83., -68.);
                        let b = pt(58., 72.);
                        c.fill_path(
                            &[
                                Cubic([a, pt(75., -52.), pt(-50., 45.), b]),
                                Quadratic([b, pt(-114., 56.), a]),
                            ],
                            Color::linear(0.23, 0.46 + mirror * 0.31, 0.94, 0.72),
                        );
                    }
                    c.rounded_rect(
                        Rect::new(x - 57., y - 61., 114., 114.),
                        57.,
                        Color::linear(0.98, 0.42, 0.15, 0.52),
                    );
                    c.parallelogram(
                        Point::new(x - 80., y + 25.),
                        Point::new(156., -63.),
                        Point::new(3., 7.5),
                        Color::WHITE.opacity(0.7),
                    );
                }
            }
        }
        "curves" => {
            for i in 0..6 {
                c.rounded_rect(
                    Rect::new(1904.375, 1064.25 + i as f32 / 1024., 32., 32.),
                    16.,
                    blue.opacity(0.28),
                );
            }
        }
        "crossing" => {
            // 近乎重合的斜边跨过很长的子格对角线，迫使多个透明遮罩反复细分。
            for i in 0..6 {
                c.parallelogram(
                    Point::new(1824.375, 984.25 + i as f32 / 1024.),
                    Point::new(192., 190.),
                    Point::new(-8., 8.),
                    blue.opacity(0.28),
                );
            }
        }
        "layers" => {
            for i in 0..8 {
                let d = i as f32 * 23.25;
                c.rounded_rect(
                    Rect::new(d, d, 3840. - 2. * d, 2160. - 2. * d),
                    22.,
                    Color::linear(0.08 * i as f32, 0.17, 0.6, 0.18),
                );
            }
        }
        "cards" => {
            for row in 0..45 {
                for col in 0..60 {
                    let rect = Rect::new(3.25 + 64. * col as f32, 3.5 + 48. * row as f32, 57., 40.);
                    c.rounded_rect(rect, 9., blue);
                    c.border(rect, 9., 1.25, Color::WHITE);
                }
            }
        }
        "bars" => {
            for i in 0..1920 {
                let h = 180. + ((i * 997) % 1950) as f32;
                c.fill_rect(Rect::new(2. * i as f32 + 0.375, 2160. - h, 1.25, h), blue);
            }
        }
        "large" | "tiny" => {
            let (size, nx, ny) = if name == "large" {
                (1500., 2, 1)
            } else {
                (9., 72, 32)
            };
            let layout = text.layout(
                "鬱",
                2000.,
                TextStyle {
                    font_size: size,
                    raster_scale: if name == "large" { 0.25 } else { 1. },
                    line_height: size * 1.2,
                    wrap: false,
                    ..Default::default()
                },
            )?;
            let line = text.resolve(&layout).unwrap();
            for y in 0..ny {
                for x in 0..nx {
                    c.text(
                        &line,
                        Point::new(
                            (x as f32 + 0.125) * 3840. / nx as f32 + 0.375,
                            (y as f32 + 0.125) * 2160. / ny as f32 + 0.125,
                        ),
                        Color::WHITE,
                    );
                }
            }
        }
        "overdraw" => {
            for i in 0..128 {
                let d = i as f32 * 0.625;
                c.rounded_rect(
                    Rect::new(1536.25 + d, 824.375 + d, 768. - 2. * d, 512. - 2. * d),
                    32.,
                    blue.opacity(0.035),
                );
            }
        }
        _ => unreachable!(),
    }
    Ok(list)
}

/// 仅供压力场景选择独立小路径实验。
pub(crate) fn axis_mode() -> render2d_gpu::AxisMode {
    use render2d_gpu::AxisMode::*;
    match std::env::var("LASER_AXIS").as_deref() {
        Ok("cell") => Cell,
        Ok("rows") => Rows,
        Ok("packed") => Packed,
        Err(_) if !explicit_options() => Packed,
        _ => Off,
    }
}

fn explicit_options() -> bool {
    [
        "LASER_STAMP",
        "LASER_AREA",
        "LASER_GLYPH",
        "LASER_EDGE_ROWS",
    ]
    .iter()
    .any(|key| std::env::var_os(key).is_some())
}

/// 只在样例和基准中解释环境变量，允许单独消融。
pub(crate) fn options() -> render2d_gpu::Options {
    if !explicit_options() && std::env::var_os("LASER_AXIS").is_none() {
        return render2d_gpu::Options::RECOMMENDED;
    }
    let on = |key: &str| std::env::var(key).as_deref() == Ok("1");
    render2d_gpu::Options {
        glyph_enabled: on("LASER_GLYPH"),
        stamp_enabled: on("LASER_STAMP"),
        area_enabled: on("LASER_AREA"),
        edge_rows: on("LASER_EDGE_ROWS"),
    }
}
