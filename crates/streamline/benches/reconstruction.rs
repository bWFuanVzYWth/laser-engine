#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "../test_support/device.rs"]
mod device;

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    use criterion::Criterion;
    use streamline::{Hooking, Quality};
    let mut criterion = Criterion::default().configure_from_args();
    device::with_device(Hooking::Early, false, |device, runtime| {
        let input = runtime.configure([1920, 1080], Quality::Quality)?;
        criterion
            .benchmark_group("streamline/1080p")
            .sample_size(10)
            .bench_function("quality", |b| {
                b.iter_custom(|iterations| {
                    device.frames(runtime, input, false, iterations).unwrap()
                });
            });
        Ok(())
    })
    .unwrap();
    criterion.final_summary();
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {}
