//! 4K 同一 HDR 色卡，计时包含生成输入、显示派发与 fence 等待。Prime 的两行仅切换自动测光强度。
#[path = "../test_support/display.rs"]
mod fixture;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use drt::{DisplayTransform::*, PrimeDrtSettings};

fn display(c: &mut Criterion) {
    let mut group = c.benchmark_group("display/4k");
    group.throughput(Throughput::Elements(3840 * 2160));
    let frame = fixture::frame(0, 0.);
    for (name, transform, strength) in [
        ("clamp", Clamp, 0.),
        ("reinhard", Reinhard, 0.),
        ("prime", PrimeDrt, 0.),
        ("prime_auto", PrimeDrt, 1.),
    ] {
        let mut gpu = fixture::renderer([3840, 2160], transform, true, false).unwrap();
        gpu.set_exposure(PrimeDrtSettings::DEFAULT, strength)
            .unwrap();
        gpu.submit(bytemuck::cast_slice(&frame)).unwrap();
        gpu.wait_for_frame().unwrap();
        group.bench_function(name, |b| {
            b.iter(|| {
                gpu.submit(bytemuck::cast_slice(&frame)).unwrap();
                gpu.wait_for_frame().unwrap();
            })
        });
        gpu.close().unwrap();
    }
    group.finish();
}
criterion_group!(benches, display);
criterion_main!(benches);
