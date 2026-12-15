//! 离屏计时与窗口抓帧共用同一份绘制列表。
use render2d::{
    Color, DrawList, Point, Rect,
    text::{TextStyle, TextSystem},
};

pub(crate) const SCENES: [&str; 8] = [
    "hud", "layers", "cards", "bars", "text", "large", "tiny", "overdraw",
];

pub(crate) fn fonts() -> Result<TextSystem> {
    Ok(TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?)
}

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) const SIZE: [u32; 2] = [3840, 2160];

pub(crate) fn scene(name: &str, text: &mut TextSystem) -> Result<DrawList> {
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
            let line = text.resolve(&layout).unwrap();
            let (nx, ny) = if name == "hud" { (1, 8) } else { (16, 72) };
            for row in 0..ny {
                for col in 0..nx {
                    let x = 12.25 + 240. * col as f32;
                    let y = 2.375 + 30. * row as f32;
                    if name == "hud" {
                        c.rounded_rect(Rect::new(x - 6., y, 220., 27.), 6., blue);
                    }
                    c.text(&line, Point::new(x, y), Color::WHITE);
                }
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
