#[path = "../test_support/display.rs"]
mod fixture;
use drt::{DisplayTransform, PrimeDrtSettings};
use std::time::Duration;
type Result = std::result::Result<(), Box<dyn std::error::Error>>;

#[cfg(feature = "circular-bloom")]
#[test]
#[ignore = "requires an idle Vulkan RT GPU"]
fn circular_bloom_matches_reference_and_preserves_raw_film_across_resize() -> Result {
    use laser_compute::{Context, Image, ImageFormat};
    let (ctx, _) = pollster::block_on(Context::headless(wgpu::Features::empty()))?;
    let reference = circular_bloom::Filter::new(&ctx)?;
    let mut gpu = fixture::renderer([257, 129], DisplayTransform::Clamp, true, true)?;
    gpu.set_exposure(PrimeDrtSettings::DEFAULT, 0.0)?;
    for size in [[257, 129], [1, 1], [65, 67]] {
        gpu.resize(winit::dpi::PhysicalSize::new(size[0], size[1]))?;
        gpu.set_circular_bloom(false)?;
        let frame = fixture::frame(3, 1.0);
        gpu.submit(bytemuck::cast_slice(&frame))?;
        let raw = gpu.read_hdr()?;
        let baseline = gpu.read_display()?;
        let input = Image::new(&ctx, [size[0], size[1], 1], ImageFormat::Rgba32Float)?;
        input.upload(&ctx, &raw)?;
        let expected = reference.bind(&ctx, &input)?;
        let mut commands = ctx.encoder();
        expected.record_into(&mut commands);
        ctx.submit_and_wait(commands)?;
        let expected = expected.output().download(&ctx)?;
        gpu.set_circular_bloom(true)?;
        // 连续两帧也覆盖工作金字塔的复用与跨帧依赖。
        for _ in 0..2 {
            gpu.submit(bytemuck::cast_slice(&frame))?;
            assert_eq!(
                gpu.read_hdr()?,
                raw,
                "bloom must preserve raw HDR and accumulation input"
            );
            let actual = gpu.read_display()?;
            assert_ne!(actual, baseline);
            for (i, pixel) in actual.chunks_exact(4).enumerate() {
                let rgba: [f32; 4] = bytemuck::pod_read_unaligned(&expected[i * 16..i * 16 + 16]);
                for c in 0..3 {
                    let target = srgb(f64::from(rgba[c]));
                    assert!(
                        pixel[c].abs_diff(target) <= 1,
                        "size={size:?} pixel={i} channel={c}: {} vs {target}",
                        pixel[c]
                    );
                }
                assert_eq!(pixel[3], 255);
            }
        }
        gpu.set_circular_bloom(false)?;
        gpu.submit(bytemuck::cast_slice(&frame))?;
        assert_eq!(
            gpu.read_display()?,
            baseline,
            "disabling bloom must restore the direct display path"
        );
    }
    gpu.close()?;
    Ok(())
}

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
        [250, 125, 66],
        [5, 121, 204],
        [14, 220, 14],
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
fn prime_hue_and_saturation_update_on_the_existing_meter() -> Result {
    let mut gpu = fixture::renderer([8, 1], DisplayTransform::PrimeDrt, true, true)?;
    gpu.set_exposure(PrimeDrtSettings::DEFAULT, 0.0)?;
    // 独立 Python f64 曲线和标准 colorsys HSV 计算的后三个色卡参考值。
    // 在同一会话中往返调整，覆盖降低饱和度、灰度端点及色相独立生效。
    for (hue, saturation, colors) in [
        (0.0, 0.0, [[250, 145, 66], [5, 124, 204], [14, 220, 14]]),
        (1.0, 0.5, [[250, 52, 0], [0, 116, 204], [0, 220, 0]]),
        // 三块色卡在 +50% 已达 HSV 饱和度上限，+100% 仍须保留色相与明度。
        (1.0, 1.0, [[250, 52, 0], [0, 116, 204], [0, 220, 0]]),
        (
            0.75,
            -0.5,
            [[250, 183, 158], [105, 162, 204], [117, 220, 117]],
        ),
        (
            0.75,
            -1.0,
            [[250, 250, 250], [204, 204, 204], [220, 220, 220]],
        ),
        (0.75, 0.0, [[250, 115, 66], [5, 120, 204], [14, 220, 14]]),
    ] {
        gpu.set_display_settings(PrimeDrtSettings::new(1.0, hue, saturation, 0.4)?)?;
        gpu.submit(bytemuck::cast_slice(&fixture::frame(0, 0.)))?;
        let image = gpu.read_display()?;
        for (i, pixel) in image.chunks_exact(4).enumerate() {
            let expected = if i < 5 {
                [[0; 3], [118; 3], [170; 3], [218; 3], [255; 3]][i]
            } else {
                colors[i - 5]
            };
            for c in 0..3 {
                assert!(
                    pixel[c].abs_diff(expected[c]) <= 1,
                    "hue={hue} saturation={saturation} patch={i}: {pixel:?} vs {expected:?}"
                );
            }
        }
    }
    gpu.close()?;
    Ok(())
}

#[test]
#[ignore = "requires an idle Vulkan RT GPU"]
fn exposure_clips_both_ends_across_all_bins() -> Result {
    // 72 个图块需要两次归并。每端裁掉 2.56 列，两端保留桶为 2 和 253。
    let size = [512, 576];
    let mut gpu = fixture::renderer(size, DisplayTransform::Clamp, true, true)?;
    gpu.set_exposure(PrimeDrtSettings::DEFAULT, 1.)?;
    gpu.submit(bytemuck::cast_slice(&fixture::frame(5, 0.)))?;
    let image = gpu.read_display()?;
    gpu.close()?;

    // 等量裁剪后左半幅仍关于 127.5 对称，右半幅的 96 桶全部保留。
    let n = size[0] * size[1];
    let retained = n - 2 * (n / 200);
    let mean = 127.5 + (96. - 127.5) * f64::from(n / 2) / f64::from(retained);
    let brightness = |bin: f64| -16. + (bin + 0.5) * (36. / 256.);
    let bias = 2. * (2. * mean - 2. - 253.) / (253. - 2.);
    let ev = 0.16f64.log2() - brightness(mean) + bias;
    for bin in 0..256 {
        let expected = srgb((brightness(bin as f64) + ev).exp2());
        let actual = image[4 * bin];
        assert!(
            actual.abs_diff(expected) <= 1,
            "bin={bin}: {actual} vs {expected}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires an idle Vulkan RT GPU"]
fn exposure_trims_masked_hdr_and_adapts_after_resize() -> Result {
    // 含不满的边缘图块。缩放前恰好 64 行，缩放后 65 行，跨越原地归并的边界。
    let mut gpu = fixture::renderer([511, 511], DisplayTransform::Clamp, true, true)?;
    gpu.set_exposure(PrimeDrtSettings::DEFAULT, 1.0)?;
    // 低高各 16 个端点均在 0.5% 裁尾内。排除负 alpha 和 NaN 后，其余样本全在一个桶。
    let target = |gray: f64| {
        let bin = ((gray.log2() + 16.) * 256. / 36.).floor();
        0.16f64.log2() - (-16. + (bin + 0.5) * 36. / 256.)
    };
    let mut ev = target(0.125);
    for (time, dt, gray, mode) in [
        (0., 0., 0.125, 1),
        (0.5, 0.5, 0.5, 4),
        (1., 0.5, 0.25, 2),
        (3., 2., 0.125, 1),
    ] {
        if time == 0.5 {
            gpu.resize(winit::dpi::PhysicalSize::new(831, 319))?;
        }
        if mode != 2 {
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

#[test]
#[ignore = "requires a Vulkan RT GPU"]
fn frozen_meter_uses_last_submission_from_first_frame_through_resize() -> Result {
    let mut gpu = fixture::renderer([129, 65], DisplayTransform::Clamp, true, true)?;
    gpu.set_exposure(PrimeDrtSettings::DEFAULT, 1.)?;
    // 冷启动直接冻结仍须测量一次。随后在实时帧中以亮场建立新的适应值。
    for (time, frozen, gray) in [(0, true, 0.125), (10, false, 0.5)] {
        gpu.freeze_exposure(frozen);
        gpu.submit_at(
            bytemuck::cast_slice(&fixture::frame(1, gray)),
            Duration::from_secs(time),
        )?;
        assert!(gpu.read_display()?[42 * 4].abs_diff(srgb(0.16)) < 5);
    }
    gpu.freeze_exposure(true);
    let mut first = None;
    for time in [20, 30, 40] {
        if time == 30 {
            gpu.resize(winit::dpi::PhysicalSize::new(131, 67))?;
        }
        gpu.submit_at(
            bytemuck::cast_slice(&fixture::frame(1, 0.125)),
            Duration::from_secs(time),
        )?;
        let value = gpu.read_display()?[42 * 4];
        assert!(
            value.abs_diff(srgb(0.04)) < 5,
            "unexpected frozen gray {value}"
        );
        assert_eq!(value, *first.get_or_insert(value));
    }
    gpu.freeze_exposure(false);
    gpu.submit_at(
        bytemuck::cast_slice(&fixture::frame(1, 0.125)),
        Duration::from_secs(50),
    )?;
    assert!(gpu.read_display()?[42 * 4].abs_diff(srgb(0.16)) < 5);
    gpu.close()?;
    Ok(())
}
