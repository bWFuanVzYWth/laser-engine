//! 固定针孔相机下的 Cornell Box 重采样实验。
use clap::{Parser, ValueEnum};
use cornell_box_scene as scene;
use laser_capture::{Image, Result};
use laser_vulkan::{FrameStatus, RayDispatch, TriangleScene};
use laser_window::winit::dpi::PhysicalSize;
use restir_experiment::program;
use std::{path::PathBuf, time::Instant};

#[derive(ValueEnum, Clone, Copy, PartialEq)]
#[repr(u32)]
enum Variant {
    Baseline,
    Mcmc,
    Conditional,
    Compatibility,
    Rgb,
    Reference,
    McmcReplay,
    McmcVertex,
    McmcPartial,
    Histogram,
    BlueDither,
    PathGuiding,
    HistogramParallel,
    HistogramPaired,
    ConditionalPaired = program::CONDITIONAL_PAIRED,
}

#[derive(Parser)]
struct Options {
    /// 输出有效邻居数、失配边数和命中标记。
    #[arg(long)]
    neighbor_stats: bool,
    /// 强制重算对称边的反向位移。
    #[arg(long)]
    retrace_pairs: bool,
    /// 输出同一条边上缓存与重算的最大绝对误差（吞吐量、Jacobian、重连 Jacobian）。
    #[arg(long, conflicts_with = "neighbor_stats")]
    check_shifts: bool,
    /// 后缀或整路径时间复用的置信权重上限。
    #[arg(long,default_value_t=20,value_parser=clap::value_parser!(u32).range(0..=1024))]
    history: u32,
    /// 首跳从路径引导分布采样的百分比。
    #[arg(long, default_value_t=50,value_parser=clap::value_parser!(u32).range(0..=99))]
    guide_percent: u32,
    /// 兼容性引导的 R² 圆盘半径。
    #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=512))]
    radius: u32,
    /// 全路径主样本空间 MH 迭代数，0 为同位移的消融基线。
    #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(0..=16))]
    mutations: u32,
    /// 延迟复用的独立积分前缀数，0 使用原单前缀实现。
    #[arg(long, default_value_t=0,value_parser=clap::value_parser!(u32).range(0..=64))]
    gather_prefixes: u32,
    /// Conditional 的直接光或间接光消融输出。
    #[arg(long, value_enum, default_value = "combined")]
    component: Component,
    /// 每个主命中独立采样的矩形灯端点数。
    #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(1..=64))]
    direct_samples: u32,
    #[arg(value_enum)]
    variant: Variant,
    #[arg(long,default_value_t=128,value_parser=clap::value_parser!(u32).range(1..))]
    width: u32,
    #[arg(long,default_value_t=128,value_parser=clap::value_parser!(u32).range(1..))]
    height: u32,
    #[arg(long,default_value_t=256,value_parser=clap::value_parser!(u32).range(1..))]
    frames: u32,
    #[arg(long,default_value_t=10,value_parser=clap::value_parser!(u32).range(1..=64))]
    bounces: u32,
    #[arg(long, default_value_t = 10101)]
    seed: u32,
    #[arg(long, conflicts_with = "output")]
    frames_dir: Option<PathBuf>,
    #[arg(long)]
    output: Option<PathBuf>,
}
#[derive(ValueEnum, Clone, Copy, PartialEq)]
#[repr(u32)]
enum Component {
    Combined,
    Direct,
    Indirect,
}
fn vec4(v: [f32; 3]) -> [f32; 4] {
    [v[0], v[1], v[2], 0.]
}

fn read_image(gpu: &mut RayDispatch) -> Result<Image> {
    let (w, h) = gpu.extent();
    Image::from_rgba32f(w, h, &gpu.read_hdr()?)
}

fn main() -> Result<()> {
    let o = Options::parse();
    let conditional = matches!(o.variant, Variant::Conditional | Variant::ConditionalPaired);
    let paired = matches!(
        o.variant,
        Variant::HistogramPaired | Variant::ConditionalPaired
    );
    if !conditional
        && (o.component != Component::Combined || o.direct_samples != 1 || o.gather_prefixes != 0)
    {
        return Err("component and direct samples require conditional".into());
    }
    if (o.neighbor_stats
        && !matches!(
            o.variant,
            Variant::Histogram
                | Variant::HistogramParallel
                | Variant::HistogramPaired
                | Variant::ConditionalPaired
        ))
        || ((o.retrace_pairs || o.check_shifts) && !paired)
    {
        return Err("invalid histogram diagnostic mode".into());
    }
    let lanes = if o.variant == Variant::Rgb { 3 } else { 1 };
    let size = PhysicalSize::new(
        o.width.checked_mul(lanes).ok_or("RGB extent overflow")?,
        o.height,
    );
    let tris = scene::triangles().collect::<Vec<_>>();
    let light = tris
        .iter()
        .position(|t| t[0][3] as u32 == scene::LIGHT)
        .ok_or("missing light")?;
    let storage = program::scene_storage(&scene::spectra::rgb_materials());
    let (slots, bytes) = program::workspace(o.width, o.height).ok_or("invalid workspace size")?;
    let camera = program::Camera {
        origin: vec4(scene::CAMERA_ORIGIN),
        forward: vec4(scene::CAMERA_FORWARD),
        right: vec4(scene::CAMERA_RIGHT.map(|v| v * o.width as f32 / o.height as f32)),
        up: vec4(scene::CAMERA_UP),
    };
    let mut gpu = RayDispatch::new(
        None,
        size,
        false,
        TriangleScene {
            triangles: &tris,
            storage: &storage,
        },
        program::program(
            o.gather_prefixes > 0 || o.variant == Variant::PathGuiding,
            o.variant == Variant::Histogram,
            paired || o.variant == Variant::HistogramParallel,
        ),
        size_of::<program::Params>(),
        None,
    )?;
    let extra = if matches!(o.variant, Variant::McmcReplay | Variant::McmcPartial) {
        u64::from(slots) * 24 * u64::from(o.bounces + 1)
    } else {
        0
    };
    let sampling_bytes = match o.variant {
        Variant::Histogram => u64::from(slots) * 4,
        Variant::PathGuiding => u64::from(slots) * 2,
        _ => 0,
    };
    let capacity = bytes * u64::from(lanes) + extra + sampling_bytes;
    u32::try_from(capacity).map_err(|_| "workspace exceeds shader address range")?;
    gpu.allocate_shader_history(capacity)?;

    if let Some(dir) = &o.frames_dir {
        std::fs::create_dir(dir)?;
    }
    let warmup = 8.min(o.frames - 1);
    let mut start = Instant::now();
    for frame in 0..o.frames {
        if frame == warmup {
            gpu.wait_for_frame()?;
            start = Instant::now();
        }
        let capture = o.frames_dir.is_some() || (o.output.is_some() && frame + 1 == o.frames);
        let mut image: Option<Image> = None;
        {
            let params = program::Params {
                tuning: [
                    o.history,
                    o.guide_percent,
                    o.height,
                    u32::from(o.neighbor_stats)
                        | (u32::from(o.retrace_pairs) << 1)
                        | (u32::from(o.check_shifts) << 2),
                ],
                camera,
                previous: camera,
                frame: [
                    frame,
                    u32::from(frame > 0),
                    o.bounces - u32::from(conditional),
                    o.seed,
                ],
                layout: [
                    slots * lanes,
                    scene::MATERIAL_COUNT as u32,
                    light as u32,
                    if o.frames_dir.is_some() { 0 } else { frame },
                ],
                corner: vec4(scene::LIGHT_CORNER),
                edge_u: vec4(scene::LIGHT_EDGE_U),
                edge_v: vec4(scene::LIGHT_EDGE_V),
                mode: [
                    o.variant as u32,
                    if o.variant == Variant::Compatibility {
                        o.radius
                    } else {
                        o.width
                    },
                    o.component as u32 + 4 * o.gather_prefixes,
                    if matches!(
                        o.variant,
                        Variant::McmcReplay | Variant::McmcVertex | Variant::McmcPartial
                    ) {
                        o.mutations
                    } else {
                        o.direct_samples
                    },
                ],
            };
            if !matches!(
                gpu.submit(bytemuck::bytes_of(&params))?,
                FrameStatus::Submitted
            ) {
                return Err("frame skipped".into());
            }
            if capture {
                let raw = read_image(&mut gpu)?;
                image = Some(if lanes == 1 {
                    raw
                } else {
                    let w = o.width as usize;
                    let pixels = raw
                        .pixels
                        .chunks_exact(3 * w)
                        .flat_map(|row| {
                            (0..w).map(move |x| [row[x][0], row[w + x][1], row[2 * w + x][2]])
                        })
                        .collect();
                    Image {
                        width: w,
                        height: raw.height,
                        pixels,
                    }
                });
            }
        }
        if let Some(im) = image {
            if let Some(dir) = &o.frames_dir {
                im.write(&dir.join(format!("{frame:06}.pfm")))?;
            } else if let Some(path) = &o.output {
                im.write(path)?;
            }
        }
    }
    gpu.wait_for_frame()?;
    if o.frames_dir.is_none() && o.output.is_none() {
        println!(
            "steady_ms {}",
            start.elapsed().as_secs_f64() * 1000. / f64::from(o.frames - warmup)
        );
    }
    gpu.close()?;
    Ok(())
}
