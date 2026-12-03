//! 初始化计时覆盖物理场的录制、提交、等待。视图基准复用已求解的物理场。
use atmosphere::{
    View,
    gpu::{Atmosphere, Context},
};
use criterion::{Criterion, criterion_group, criterion_main};
use std::time::{Duration, Instant};
fn sky(c: &mut Criterion) {
    let (ctx, _) = pollster::block_on(Context::headless(
        laser_compute::wgpu::Features::FLOAT32_FILTERABLE,
    ))
    .unwrap();
    let mut group = c.benchmark_group("atmosphere");
    group.sample_size(10);
    group.bench_function("initialize", |b| {
        b.iter_custom(|n| {
            let mut total = Duration::ZERO;
            for _ in 0..n {
                let mut sky = Atmosphere::new(&ctx).unwrap();
                let start = Instant::now();
                let mut encoder = ctx.encoder();
                sky.initialize(&mut encoder).unwrap();
                ctx.submit_and_wait(encoder).unwrap();
                total += start.elapsed();
            }
            total
        })
    });
    let mut sky = Atmosphere::new(&ctx).unwrap();
    let mut init = ctx.encoder();
    sky.initialize(&mut init).unwrap();
    ctx.submit_and_wait(init).unwrap();
    sky.release_initialization();
    for (name, both) in [("view_projection", false), ("view_altitude", true)] {
        let mut step = false;
        group.bench_function(name, |b| {
            b.iter(|| {
                step = !step;
                let view = View {
                    altitude_km: if both && step { 1.0 } else { 0.002 },
                    right: [if step { 1.5 } else { 1.0 }, 0., 0.],
                    ..Default::default()
                };
                sky.prepare(view).unwrap();
                let mut encoder = ctx.encoder();
                sky.record_into(&mut encoder);
                ctx.submit_and_wait(encoder).unwrap();
            })
        });
    }
    group.finish();
}
criterion_group!(benches, sky);
criterion_main!(benches);
