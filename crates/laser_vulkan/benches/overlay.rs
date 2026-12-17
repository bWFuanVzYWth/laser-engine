//! 4K 离屏稳态测试。固定排版，每帧重新准备实例、分块、上传和提交。
#[path = "../test_support/display.rs"]
mod fixture;
#[path = "../test_support/fractal_scene.rs"]
mod fractal_scene;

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

// 离线评估按包围盒密度分流的极限。只统计树的四边形，忽略其他阻挡物和裁剪。
// 二维差分不枚举包围盒内部；再对超预算块求积分图，查询整层能否退出扫描。
fn describe_quads(list: &render2d::DrawList, size: [u32; 2], scale: f32) {
    for side in [16, 4, 1] {
        let [w, h] = size.map(|n| n.div_ceil(side) as usize + 1);
        let mut count = vec![0i32; w * h];
        let mut boxes = Vec::new();
        let s = scale as f64;
        for [p, a, b] in list.shapes().iter().filter_map(|shape| shape.basis) {
            let axis = |x: f32, u: f32, v: f32, n: usize| {
                let (x, u, v) = (x as f64, u as f64, v as f64);
                let lo = (x + u.min(0.) + v.min(0.)) * s - 1.5;
                let hi = (x + u.max(0.) + v.max(0.)) * s + 1.5;
                (
                    (lo / side as f64).floor() as usize,
                    ((hi / side as f64).ceil() as usize).min(n - 1),
                )
            };
            let (l, r) = axis(p.x, a.x, b.x, w);
            let (t, d) = axis(p.y, a.y, b.y, h);
            if l >= r || t >= d {
                continue;
            }
            count[t * w + l] += 1;
            count[t * w + r] -= 1;
            count[d * w + l] -= 1;
            count[d * w + r] += 1;
            boxes.push([t * w + l, t * w + r, d * w + l, d * w + r]);
        }
        if boxes.is_empty() {
            return;
        }
        for y in 0..h {
            let mut row = 0;
            for j in y * w..(y + 1) * w {
                row += count[j];
                count[j] = row + if y > 0 { count[j - w] } else { 0 };
            }
        }
        let total = count.iter().map(|&n| n as u64).sum::<u64>();
        let mut prefix = vec![0i32; w * h];
        for limit in [1, 4, 8, 16, 32] {
            let mut refs = 0u64;
            for y in 1..h {
                let mut row = 0;
                for j in y * w + 1..(y + 1) * w {
                    let n = count[j - w - 1];
                    if n > limit {
                        row += 1
                    } else {
                        refs += n as u64
                    }
                    prefix[j] = prefix[j - w] + row;
                }
            }
            let layers = boxes
                .iter()
                .filter(|&&[a, b, c, d]| prefix[d] - prefix[c] == prefix[b] - prefix[a])
                .count();
            eprintln!(
                "quad side={side} limit={limit} refs={refs}/{total} layers={layers}/{}",
                boxes.len()
            );
        }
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
        let table = item[9].to_bits() as usize;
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
fn describe_tiles(
    name: &str,
    filter: ReconstructionFilter,
    overlay: &Frame2d,
    fractal: Option<&fractal_scene::Scene>,
) {
    // 只读最后一帧的块表。引用槽位不代表实际执行次数。
    if let Some(p) = overlay.jump_profile() {
        eprintln!("profile_us={p:?}");
    }
    if let Some(s) = overlay.jump_stats() {
        eprintln!("jump {s:?}");
    }
    let raw: &[u32] = bytemuck::cast_slice(overlay.tile_data());
    // 扫描块只有一个表实例。还原该表引用的真实片段数，避免将密集块报告为 1。
    let items: &[[u32; 12]] = bytemuck::cast_slice(overlay.instances());
    let words: &[u32] = bytemuck::cast_slice(overlay.outlines());
    let load = |h: &[u32]| {
        let stride = overlay.reference_stride();
        let i = raw[h[2] as usize] & if stride == 1 { 0xfffff } else { u32::MAX };
        let item = items[i as usize];
        if item[8] == 5f32.to_bits() {
            return words[item[9] as usize];
        }
        if item[8] != 4f32.to_bits() {
            return (h[3] - h[2]) / stride;
        }
        let base = item[9];
        let tag = words[base as usize];
        let payload = tag & 0x3fff_ffff;
        if tag >> 31 == 0 {
            payload
        } else {
            let stride = if tag & 0x4000_0000 != 0 { 8 } else { 13 };
            (payload - base - 2) / stride
        }
    };
    let mut lens: Vec<_> = raw
        .chunks_exact(4)
        .take(overlay.tile_count() as usize)
        .map(load)
        .collect();
    lens.sort_unstable();
    let percentile = |q: usize| {
        lens.get((lens.len() * q).div_ceil(100).saturating_sub(1))
            .copied()
            .unwrap_or(0)
    };
    let refs = lens.iter().copied().map(u64::from).sum::<u64>();
    eprintln!(
        "{name} {filter:?} instances={} tiles={} refs={} p50={} p95={} p99={} max={} table_bytes={} outline_bytes={}",
        overlay.instances().len() / 48,
        lens.len(),
        refs,
        percentile(50),
        percentile(95),
        percentile(99),
        percentile(100),
        raw.len() * 4,
        overlay.outlines().len()
    );
    if overlay.device_bin_bytes() != 0 {
        eprintln!(
            "device bins scratch_bytes={} runs={} source_tiles={} foreground_bytes={}",
            overlay.device_bin_bytes(),
            items.len(),
            items
                .iter()
                .map(|item| f32::from_bits(item[2]) as usize / 16)
                .sum::<usize>(),
            items.len() * 2048
        );
    }
    if let Some(scene) = fractal {
        scene.describe();
        let hot = raw
            .chunks_exact(4)
            .take(overlay.tile_count() as usize)
            .max_by_key(|h| load(h));
        let top = lens
            .iter()
            .rev()
            .take(lens.len().div_ceil(100))
            .map(|x| u64::from(*x))
            .sum::<u64>();
        eprintln!(
            "max_tile_xy={:?} top_1pct_refs={top}/{refs}",
            hot.map(|h| [h[0], h[1]])
        );
    }
}
fn main() -> Result<()> {
    let warm = count("LASER_WARMUP", 24)?;
    let frames = count("LASER_FRAMES", 80)?;
    if frames == 0 || warm.checked_add(frames).is_none() {
        return Err("LASER_FRAMES must be positive".into());
    }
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
    let cpu_only = count("LASER_GEOMETRY_ONLY", 0)? != 0;
    let mut fractal = selection
        .as_deref()
        .filter(|s| matches!(*s, "tree" | "fern" | "dragon"))
        .map(|s| fractal_scene::Scene::new(s, &motion))
        .transpose()?;
    let size = fractal.as_ref().map_or(SIZE, fractal_scene::Scene::size);
    let scale = fractal.as_ref().map_or(1., |s| s.scale);
    let filters: &[_] = match std::env::var("LASER_FILTER").as_deref() {
        Ok("box") => &[ReconstructionFilter::Box],
        Ok("mitchell") => &[ReconstructionFilter::Mitchell],
        Err(_) => &[ReconstructionFilter::Box, ReconstructionFilter::Mitchell],
        _ => return Err("invalid LASER_FILTER".into()),
    };
    if let Some(name) = &selection
        && fractal.is_none()
        && !SCENES.contains(&name.as_str())
    {
        return Err("unknown LASER_SCENE".into());
    }
    let mut text = fonts()?;
    let mut overlay = if std::env::var("LASER_SPATIAL").as_deref() == Ok("1") {
        Frame2d::with_spatial_index()
    } else {
        Frame2d::default()
    };
    overlay.set_jump_profiling(count("LASER_JUMP_PROFILE", 0)? != 0);
    let options = overlay::options();
    overlay.set_axis_mode(overlay::axis_mode());
    overlay.set_device_bins(std::env::var("LASER_DEVICE_BINS").as_deref() != Ok("0"));
    overlay.set_rect_bins(std::env::var("LASER_RECT_BINS").as_deref() != Ok("0"));
    overlay.set_cache_enabled(count("LASER_CACHE", 0)? != 0);
    if let Ok(s) = std::env::var("LASER_GRID_BYTES") {
        overlay.set_grid_budget(s.parse()?);
    }
    if cpu_only {
        let scene = fractal
            .as_mut()
            .ok_or("LASER_GEOMETRY_ONLY requires tree, fern or dragon")?;
        for &filter in filters {
            overlay.set_filter(filter);
            let list = scene.frame(0, filter, &mut text);
            if count("LASER_QUAD_PROFILE", 0)? != 0 {
                describe_quads(list, size, scale);
            }
            overlay.prepare(list, &mut text, size, scale)?;
            describe_tiles(selection.as_deref().unwrap(), filter, &overlay, Some(scene));
        }
        return Ok(());
    }
    let mut gpu = fixture::renderer(size, drt::DisplayTransform::Clamp, true, false)?;
    gpu.set_stage_timing(true)?;
    gpu.set_exposure(drt::PrimeDrtSettings::DEFAULT, 0.)?;
    let input = if fractal.is_some() {
        fixture::frame(0, 0.)
    } else {
        fixture::frame(3, 1.)
    };
    println!("scene,filter,frame,prepare_us,upload_us,overlay_us,wall_us");
    for name in SCENES.into_iter().chain(["tree", "fern", "dragon"]) {
        // 极端遮挡单独运行，默认八个场景保持与历史数据可比。
        if selection.as_deref().map_or(
            matches!(
                name,
                "crossing"
                    | "dense"
                    | "deep"
                    | "curves"
                    | "shuffled"
                    | "diagonal"
                    | "comb"
                    | "bezier"
                    | "tree"
                    | "fern"
                    | "dragon"
            ),
            |s| s != name,
        ) {
            continue;
        }
        let sequence = if fractal.is_none() {
            Some(Sequence::new(name, &motion, &mut text)?)
        } else {
            None
        };
        for &filter in filters {
            overlay.set_filter(filter);
            let mut rows = Vec::with_capacity(frames);
            let device_tree = count("LASER_GPU_TREE", 0)? != 0;
            if device_tree && (filter != ReconstructionFilter::Mitchell || fractal.is_none()) {
                return Err("LASER_GPU_TREE requires Mitchell and a tree".into());
            }
            let mut attempts = 0;
            let mut hits = 0;
            let mut peak = 0;
            let mut prepare = |gpu: &mut laser_vulkan::RayDispatch, n: usize| -> Result<_> {
                let begin = Instant::now();
                if device_tree {
                    attempts += 1;
                    let tree = fractal.as_mut().unwrap().gpu_tree(n)?;
                    let prepared = Instant::now();
                    if let Some(max) = gpu.try_square_tree(&tree)? {
                        hits += 1;
                        peak = peak.max(max);
                        return Ok((begin, prepared));
                    }
                }
                let list = if let Some(scene) = &mut fractal {
                    scene.frame(n, filter, &mut text)
                } else {
                    sequence.as_ref().unwrap().frame(n)
                };
                let start = if device_tree { begin } else { Instant::now() };
                overlay.prepare(list, &mut text, size, scale)?;
                let prepared = Instant::now();
                gpu.set_overlay_with_options(&overlay, options)?;
                Ok((start, prepared))
            };
            for n in 0..warm + frames {
                let (start, prepared) = prepare(&mut gpu, n)?;
                let uploaded = Instant::now();
                if n == 0 {
                    eprintln!("{name} {filter:?} first prepare {:?}", prepared - start);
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
            // 串行分项计时外另测吞吐。set_overlay 收回前帧资源，允许准备与前帧设备工作重叠。
            if std::env::var("LASER_PIPELINED").as_deref() == Ok("1") && frames > 0 {
                let start = Instant::now();
                for n in warm..warm + frames {
                    prepare(&mut gpu, n)?;
                    gpu.submit(bytemuck::cast_slice(&input))?;
                }
                gpu.wait_for_frame()?;
                eprintln!(
                    "{name} {filter:?} pipelined_fps={:.3}",
                    frames as f64 / start.elapsed().as_secs_f64()
                );
            }
            if device_tree {
                eprintln!("device tree accepted={hits}/{attempts} peak={peak}");
            } else {
                describe_tiles(name, filter, &overlay, fractal.as_ref());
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
                if filter == ReconstructionFilter::Mitchell
                    && overlay::axis_mode() != render2d_gpu::AxisMode::Off
                {
                    let mut planner = render2d_gpu::Planner::default();
                    let plan = planner.plan(&overlay, options)?;
                    describe_axis(&overlay, &plan);
                }
            }
            let display = gpu.read_display()?;
            if let Some(dir) = std::env::var_os("LASER_UI_PROBES") {
                let path = std::path::PathBuf::from(dir).join(format!("{name}-{filter:?}.png"));
                let mut enc = png::Encoder::new(
                    std::io::BufWriter::new(std::fs::File::create(path)?),
                    size[0],
                    size[1],
                );
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header()?.write_image_data(&display)?;
            }
            let hash = Sha256::digest(display)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            for (n, [a, b, g, w]) in rows.iter().enumerate() {
                println!("{name},{filter:?},{n},{a:.3},{b:.3},{g:.3},{w:.3}");
            }
            let mut times = rows.iter().map(|v| v[2]).collect::<Vec<_>>();
            times.sort_unstable_by(f64::total_cmp);
            if fractal.is_some() {
                let worst = rows
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| a[2].total_cmp(&b[2]))
                    .unwrap()
                    .0;
                eprintln!(
                    "GPU p99/max {:.3}/{:.3} ms worst_sample={worst} sequence_index={}",
                    times[(frames * 99).div_ceil(100) - 1] / 1e3,
                    times[frames - 1] / 1e3,
                    warm + worst
                );
            }
            eprintln!(
                "{name} {filter:?} GPU p50/p95 {:.3}/{:.3} ms sha256={hash}",
                times[frames.div_ceil(2) - 1] / 1e3,
                times[(frames * 95).div_ceil(100) - 1] / 1e3
            );
        }
    }
    Ok(())
}
