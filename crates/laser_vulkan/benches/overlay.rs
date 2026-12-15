//! 4K 离屏稳态测试。固定排版，每帧重新准备实例、分块、上传和提交。
#[path = "../test_support/display.rs"]
mod fixture;

use render2d::{
    Color, DrawList, Point, Rect,
    text::{TextStyle, TextSystem},
};
use render2d_gpu::{Frame2d, ReconstructionFilter};
use sha2::{Digest, Sha256};
use std::time::Instant;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SIZE: [u32; 2] = [3840, 2160];

fn scene(name: &str, text: &mut TextSystem) -> Result<DrawList> {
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
        _ => unreachable!(),
    }
    Ok(list)
}

fn count(key: &str, default: usize) -> Result<usize> {
    match std::env::var(key) {
        Ok(s) => Ok(s.parse()?),
        Err(_) => Ok(default),
    }
}

fn main() -> Result<()> {
    let warm = count("LASER_WARMUP", 24)?;
    let frames = count("LASER_FRAMES", 80)?;
    if frames == 0 {
        return Err("LASER_FRAMES must be positive".into());
    }
    let mut text = TextSystem::new(
        [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
        Default::default(),
    )?;
    let mut gpu = fixture::renderer(SIZE, drt::DisplayTransform::Clamp, true, false)?;
    gpu.set_stage_timing(true)?;
    gpu.set_exposure(drt::PrimeDrtSettings::DEFAULT, 0.)?;
    let input = fixture::frame(3, 1.);
    let mut overlay = Frame2d::default();
    println!("scene,filter,frame,prepare_us,upload_us,overlay_us,wall_us");
    for name in ["hud", "layers", "cards", "bars", "text"] {
        let list = scene(name, &mut text)?;
        for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
            overlay.set_filter(filter);
            let mut rows = Vec::with_capacity(frames);
            for n in 0..warm + frames {
                let start = Instant::now();
                overlay.prepare(&list, &mut text, SIZE, 1.)?;
                let prepared = Instant::now();
                gpu.set_overlay(&overlay)?;
                let uploaded = Instant::now();
                gpu.submit(bytemuck::cast_slice(&input))?;
                gpu.wait_for_frame()?;
                let elapsed = start.elapsed();
                let stage = gpu.read_stage_timing()?;
                if n >= warm {
                    rows.push(
                        [
                            prepared - start,
                            uploaded - prepared,
                            stage.overlay,
                            elapsed,
                        ]
                        .map(|t| t.as_secs_f64() * 1e6),
                    );
                }
            }
            let hash = Sha256::digest(gpu.read_display()?)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            for (n, [a, b, g, w]) in rows.iter().enumerate() {
                println!("{name},{filter:?},{n},{a:.3},{b:.3},{g:.3},{w:.3}");
            }
            let mut times = rows.iter().map(|v| v[2]).collect::<Vec<_>>();
            times.sort_unstable_by(f64::total_cmp);
            eprintln!(
                "{name} {filter:?} GPU p50/p95 {:.3}/{:.3} ms sha256={hash}",
                times[frames.div_ceil(2) - 1] / 1e3,
                times[(frames * 95).div_ceil(100) - 1] / 1e3
            );
        }
    }
    Ok(())
}
