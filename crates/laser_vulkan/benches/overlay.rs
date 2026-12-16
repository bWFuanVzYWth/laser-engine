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

// 只在计时之外读取调度表。行带访问量是工作量代理，不等于 GPU 的有效曲线片段数。
fn describe_axis(frame: &Frame2d, plan: &render2d_gpu::FramePlan<'_>) {
    let a = plan.work.axis;
    if a.images == 0 {
        eprintln!("axis fallback");
        return;
    }
    let words: &[u32] = bytemuck::cast_slice(frame.outlines());
    let items: &[[f32; 12]] = bytemuck::cast_slice(frame.instances());
    let begin = plan.work.stamp.start as usize - plan.tiles.data.len() / 4;
    let mut lengths = Vec::with_capacity(a.rows as usize);
    let mut cells = 0u64;
    let mut candidates = 0u64;
    for job in plan.tail[begin..].chunks_exact(4).take(a.images as usize) {
        let item = items[job[0] as usize];
        let bands = item[10] as usize;
        let table = item[9] as usize;
        let width = (item[2] * 4.).ceil() as u32 + 1;
        for y in 0..=(item[3] * 4.).ceil() as u32 {
            let origin = ((item[1] * 4.).fract() - y as f32) * 0.25;
            let band = |h: f32| (((h - origin) / item[3]).clamp(0., 1.) * bands as f32) as usize;
            let start = table + 2 * band(0.).min(bands - 1);
            let end = table + 2 * band(0.25).min(bands - 1);
            let len = words[end + 1] - words[start];
            lengths.push(len);
            candidates += u64::from(len);
            cells += u64::from(width);
        }
    }
    lengths.sort_unstable();
    let percentiles = [50, 95, 99, 100].map(|p| lengths[(lengths.len() * p).div_ceil(100) - 1]);
    let input = frame.instances().len() + a.tile_upload_bytes as usize;
    eprintln!(
        "axis {a:?} cells={cells} band_refs={candidates} refs_p50_p95_p99_max={percentiles:?} instance_tile_bytes={input} workspace={} stages={:?}",
        plan.bytes, plan.work.stages
    );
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
    overlay.set_axis_mode(overlay::axis_mode());
    overlay.set_jump_enabled(std::env::var("LASER_JUMP").as_deref() == Ok("1"));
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
        matches!(
            motion.as_str(),
            "edit" | "scroll" | "tint" | "phase" | "mixed" | "recolor"
        )
        .then(|| "text".into())
    });
    if let Some(name) = &selection
        && !SCENES.contains(&name.as_str())
    {
        return Err("unknown LASER_SCENE".into());
    }
    for name in SCENES {
        // 极端遮挡单独运行，默认八个场景保持与历史数据可比。
        if selection.as_deref().map_or(
            matches!(
                name,
                "crossing" | "dense" | "deep" | "curves" | "shuffled" | "diagonal" | "comb"
            ),
            |s| s != name,
        ) {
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
            // 只读最后一帧的块表。引用槽位不代表实际执行次数。
            if let Some(s) = overlay.jump_stats() {
                eprintln!("jump {s:?}");
            }
            let raw: &[u32] = bytemuck::cast_slice(overlay.tile_data());
            let mut lens: Vec<_> = raw
                .chunks_exact(4)
                .take(overlay.tile_count() as usize)
                .map(|h| (h[3] - h[2]) / overlay.reference_stride())
                .collect();
            lens.sort_unstable();
            let percentile = |q: usize| {
                lens.get((lens.len() * q).div_ceil(100).saturating_sub(1))
                    .copied()
                    .unwrap_or(0)
            };
            let refs = lens.iter().copied().map(u64::from).sum::<u64>();
            eprintln!(
                "{name} {filter:?} instances={} tiles={} refs={} p50={} p95={} p99={} max={} table_bytes={}",
                overlay.instances().len() / 48,
                lens.len(),
                refs,
                percentile(50),
                percentile(95),
                percentile(99),
                percentile(100),
                raw.len() * 4
            );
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
                    let single = overlay.plan_glyphs(isolated, &mut order.clone());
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
            if filter == ReconstructionFilter::Mitchell && std::env::var_os("LASER_AXIS").is_some()
            {
                let mut planner = render2d_gpu::Planner::default();
                let plan = planner.plan(&overlay, render2d_gpu::Options::default())?;
                describe_axis(&overlay, &plan);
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
