//! 4K 离屏稳态测试。固定排版，每帧重新准备实例、分块、上传和提交。
#[path = "../test_support/display.rs"]
mod fixture;

#[path = "../test_support/overlay.rs"]
mod overlay;
use overlay::{Result, SCENES, SIZE, fonts, scene};
use render2d_gpu::{Frame2d, ReconstructionFilter};
use sha2::{Digest, Sha256};
use std::time::Instant;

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
    let mut text = fonts()?;
    let mut gpu = fixture::renderer(SIZE, drt::DisplayTransform::Clamp, true, false)?;
    gpu.set_stage_timing(true)?;
    gpu.set_exposure(drt::PrimeDrtSettings::DEFAULT, 0.)?;
    let input = fixture::frame(3, 1.);
    let mut overlay = Frame2d::default();
    overlay.set_cache_enabled(count("LASER_CACHE", 0)? != 0);
    if let Ok(s) = std::env::var("LASER_GRID_BYTES") {
        overlay.set_grid_budget(s.parse()?);
    }
    println!("scene,filter,frame,prepare_us,upload_us,overlay_us,wall_us");
    let moving = count("LASER_MOVE", 0)? != 0;
    let selection = std::env::var("LASER_SCENE").ok();
    if let Some(name) = &selection
        && !SCENES.contains(&name.as_str())
    {
        return Err("unknown LASER_SCENE".into());
    }
    for name in SCENES {
        if selection.as_deref().is_some_and(|s| s != name) {
            continue;
        }
        let list = scene(name, &mut text)?;
        // 光标交替出现和消失，场景描述仍在计时之外。
        let alternate = moving.then(|| {
            let mut alternate = list.clone();
            use render2d::{Color, Rect};
            alternate.canvas(Rect::new(0., 0., 3840., 2160.)).fill_rect(
                Rect::new(6.25, 3., 36., 25.),
                Color::linear(1., 0.2, 0., 0.7),
            );
            alternate
        });
        for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
            overlay.set_filter(filter);
            let mut rows = Vec::with_capacity(frames);
            for n in 0..warm + frames {
                let list = if n % 2 == 1 {
                    alternate.as_ref().unwrap_or(&list)
                } else {
                    &list
                };
                let start = Instant::now();
                overlay.prepare(list, &mut text, SIZE, 1.)?;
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
            let (_, jobs, bytes) = overlay.grid_dispatch();
            eprintln!("{name} {filter:?} grid jobs={jobs} bytes={bytes}");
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
