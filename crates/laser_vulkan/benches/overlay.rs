//! 4K 离屏稳态测试。固定排版，每帧重新准备实例、分块、上传和提交。
#[path = "../test_support/display.rs"]
mod fixture;

#[path = "../test_support/overlay.rs"]
mod overlay;
use overlay::{Result, SCENES, SIZE, Sequence, fonts};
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
    let mut overlay = if std::env::var("LASER_SPATIAL").as_deref() == Ok("1") {
        Frame2d::with_spatial_index()
    } else {
        Frame2d::default()
    };
    overlay.set_cache_enabled(count("LASER_CACHE", 0)? != 0);
    if let Ok(s) = std::env::var("LASER_GRID_BYTES") {
        overlay.set_grid_budget(s.parse()?);
    }
    println!("scene,filter,frame,prepare_us,upload_us,overlay_us,wall_us");
    let moving = count("LASER_MOVE", 0)? != 0;
    let motion = std::env::var("LASER_MOTION").unwrap_or_else(|_| {
        if moving {
            "blink".into()
        } else {
            "static".into()
        }
    });
    let selection = std::env::var("LASER_SCENE").ok().or_else(|| {
        matches!(motion.as_str(), "edit" | "scroll" | "tint" | "phase").then(|| "text".into())
    });
    if let Some(name) = &selection
        && !SCENES.contains(&name.as_str())
    {
        return Err("unknown LASER_SCENE".into());
    }
    for name in SCENES {
        if selection.as_deref().is_some_and(|s| s != name) {
            continue;
        }
        let sequence = Sequence::new(name, &motion, &mut text)?;
        for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
            overlay.set_filter(filter);
            let mut rows = Vec::with_capacity(frames);
            for n in 0..warm + frames {
                let list = sequence.frame(n);
                let start = Instant::now();
                overlay.prepare(list, &mut text, SIZE, 1.)?;
                let prepared = Instant::now();
                gpu.set_overlay(&overlay)?;
                let uploaded = Instant::now();
                if n == 0 {
                    eprintln!(
                        "{name} {filter:?} first prepare {:?} index {:?}",
                        prepared - start,
                        overlay.spatial_stats()
                    );
                }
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
            eprintln!(
                "{name} {filter:?} grid jobs={jobs} bytes={bytes} rasters={}",
                overlay.raster_count()
            );
            if filter == ReconstructionFilter::Mitchell
                && (std::env::var("LASER_AREA").as_deref() == Ok("1")
                    || std::env::var("LASER_STAMP").as_deref() == Ok("1")
                    || std::env::var("LASER_GLYPH").as_deref() == Ok("1"))
            {
                let mut order = Vec::new();
                let full = render2d_gpu::TilePlan {
                    data: overlay.tile_data(),
                    dirty_count: overlay.tile_count(),
                    ..Default::default()
                };
                let isolated = overlay.split_paths(&full, &mut order);
                if std::env::var("LASER_GLYPH").as_deref() == Ok("1") {
                    let single = overlay.plan_glyphs(isolated, &mut Vec::new());
                    eprintln!(
                        "{name} full glyph candidate jobs={} bytes={} hits={} grid_bytes={}",
                        single.count,
                        single.bytes,
                        single.hits,
                        u64::from(single.base) * 4
                    );
                }
                let plan = overlay.plan_areas(
                    &mut order,
                    std::env::var("LASER_STAMP").as_deref() == Ok("1"),
                );
                let stamps = overlay.plan_stamps(
                    &full,
                    isolated,
                    &plan,
                    &mut order,
                    &mut Default::default(),
                );
                eprintln!(
                    "{name} full stamp candidate jobs={} bytes={} hits={}/{isolated}/{}",
                    stamps.count,
                    stamps.bytes,
                    stamps.hits,
                    overlay.tile_count()
                );
                eprintln!(
                    "{name} full area candidate jobs={} bytes={}",
                    plan.count, plan.bytes
                );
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
