//! 预热各采样器的光追管线，轮换测量从 CPU 提交到 GPU 执行完成的耗时。
use super::{Options, Renderer, Result, Sampler};
use std::time::Instant;
use winit::dpi::PhysicalSize;

fn batch(renderer: &mut Renderer, frames: u64) -> Result<f64> {
    let start = Instant::now();
    for _ in 0..frames {
        renderer.render()?;
    }
    renderer.wait_for_frame()?;
    Ok(start.elapsed().as_secs_f64() * 1000.0 / frames as f64)
}

pub(super) fn run(options: &Options) -> Result<()> {
    let size = PhysicalSize::new(options.width, options.height);
    let frames = if options.frames == 0 {
        4
    } else {
        options.frames
    };
    let create = |sampler| {
        Renderer::new(
            None,
            size,
            options.bounces,
            options.validate,
            options.seed,
            sampler,
            options.integrator,
        )
    };
    let samplers = [
        ("Cycles Pure", Sampler::CyclesPure),
        ("PCG4D", Sampler::Pcg4d),
    ];
    let mut renderers = samplers
        .iter()
        .map(|&(_, sampler)| create(sampler))
        .collect::<Result<Vec<_>>>()?;
    for renderer in &mut renderers {
        batch(renderer, 4)?;
    }
    println!(
        "{}×{}，最多 {} 次反弹，每轮 {} 帧",
        size.width, size.height, options.bounces, frames
    );
    let mut timings = vec![[0.0; 6]; samplers.len()];
    for round in 0..6 {
        for offset in 0..renderers.len() {
            let index = (round + offset) % renderers.len();
            timings[index][round] = batch(&mut renderers[index], frames)?;
        }
    }
    for ((name, _), mut times) in samplers.into_iter().zip(timings) {
        println!("{name} 每轮 ms/spp {times:.2?}");
        times.sort_by(f64::total_cmp);
        println!("{name} 中位数 {:.3} ms/spp", (times[2] + times[3]) / 2.0);
    }
    Ok(())
}
