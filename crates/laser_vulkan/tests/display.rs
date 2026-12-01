#[path = "../test_support/display.rs"]
mod fixture;
use drt::{DisplayTransform, PrimeDrtSettings};
use std::time::Duration;
type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn srgb(linear: f64) -> u8 {
    let x = linear.clamp(0., 1.);
    let s = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    };
    (255. * s).round() as u8
}

#[test]
#[ignore = "requires an idle Vulkan RT GPU"]
fn display_curves_match_reference_patches() -> Result {
    use DisplayTransform::*;
    let patches = [
        [0.; 3],
        [0.18; 3],
        [0.4; 3],
        [1.; 3],
        [46.08; 3],
        [5., 0.25, 0.02],
        [-0.3, 0.2, 0.7],
        [0., 1., 0.],
    ];
    // 独立 f64 虚拟色域曲线与 HSV 参考计算，量化到 RGBA8 前不截去负 outset。
    let prime = [
        [0; 3],
        [118; 3],
        [170; 3],
        [218; 3],
        [255; 3],
        [250, 108, 57],
        [0, 117, 204],
        [4, 220, 4],
    ];
    for transform in [Clamp, Reinhard, PrimeDrt] {
        let mut gpu = fixture::renderer([9, 3], transform, false, true)?;
        gpu.submit(bytemuck::cast_slice(&fixture::frame(0, 0.)))?;
        for (i, pixel) in gpu.read_display()?.chunks_exact(4).enumerate() {
            let rgb = patches[i % 8];
            let expected = match transform {
                Clamp => rgb.map(srgb),
                Reinhard => rgb.map(|x| srgb(x / (1. + x))),
                PrimeDrt => prime[i % 8],
                _ => unreachable!(),
            };
            for c in 0..3 {
                assert!(
                    pixel[c].abs_diff(expected[c]) <= 1,
                    "patch {i}: {pixel:?} vs {expected:?}"
                );
            }
            assert_eq!(pixel[3], 255);
        }
        gpu.close()?;
    }
    Ok(())
}

#[test]
#[ignore = "requires an idle Vulkan RT GPU"]
fn exposure_trims_masked_hdr_and_adapts_after_resize() -> Result {
    let mut gpu = fixture::renderer([129, 65], DisplayTransform::Clamp, true, true)?;
    gpu.set_exposure(PrimeDrtSettings::DEFAULT, 1.0)?;
    // 低高各 16 个端点均在 0.5% 裁尾内。排除负 alpha 和 NaN 后，其余样本全在一个桶。
    let target = |gray: f64| {
        let bin = ((gray.log2() + 16.) * 256. / 36.).floor();
        0.16f64.log2() - (-16. + (bin + 0.5) * 36. / 256.)
    };
    let mut ev = target(0.125);
    for (time, dt, gray, mode) in [
        (0., 0., 0.125, 1),
        (0.5, 0.5, 0.5, 1),
        (1., 0.5, 0.25, 2),
        (3., 2., 0.125, 1),
    ] {
        if time == 0.5 {
            gpu.resize(winit::dpi::PhysicalSize::new(131, 67))?;
        }
        if mode == 1 {
            let next = target(gray);
            let t90 = if next < ev { 0.5 } else { 2. };
            ev += (next - ev) * (1. - 10f64.powf(-dt / t90));
        }
        gpu.submit_at(
            bytemuck::cast_slice(&fixture::frame(mode, gray as f32)),
            Duration::from_secs_f64(time),
        )?;
        let image = gpu.read_display()?;
        let expected = srgb(gray * ev.exp2());
        assert!(
            image[42 * 4].abs_diff(expected) <= 1,
            "time {time}: {} vs {expected}",
            image[42 * 4]
        );
    }
    gpu.close()?;
    Ok(())
}
