use laser_vulkan::{RayDispatch, RayOutput, RayProgram, TriangleScene};
use std::{fs, path::Path, process::Command};
use winit::dpi::PhysicalSize;

fn texel(i: usize, second: bool) -> [f32; 4] {
    let [x, y, z] = [(i % 3) as f32, ((i / 3) % 4) as f32, (i / 12) as f32];
    let a = [x + 2. * y + 3. * z, 2. * x + y - z, z - x, 1. + y];
    a.map(|v| if second { -v * 0.0625 } else { v * 0.0625 })
}

fn check(bytes: &[u8], second: bool, offset: f32) {
    for (i, pixel) in bytes.as_chunks::<16>().0.iter().enumerate() {
        let p = if i < 60 {
            [(i % 3) as f32, ((i / 3) % 4) as f32, (i / 12) as f32]
        } else {
            let uvw = [i % 17, (i * 7) % 17, (i * 11) % 17].map(|v| v as f32 * (1.3 / 16.) - 0.15);
            std::array::from_fn(|a| (uvw[a] * [3., 4., 5.][a] - 0.5).clamp(0., [2., 3., 4.][a]))
        };
        let lo = p.map(|v| v as usize);
        let f = std::array::from_fn::<_, 3, _>(|a| p[a] - lo[a] as f32);
        let mut expected = [0.; 4];
        for corner in 0..8 {
            let q =
                std::array::from_fn::<_, 3, _>(|a| (lo[a] + ((corner >> a) & 1)).min([2, 3, 4][a]));
            let w = (0..3)
                .map(|a| {
                    if (corner >> a) & 1 == 0 {
                        1. - f[a]
                    } else {
                        f[a]
                    }
                })
                .product::<f32>();
            for (c, v) in texel(q[0] + 3 * (q[1] + 4 * q[2]), second)
                .into_iter()
                .enumerate()
            {
                expected[c] += w * v;
            }
        }
        for c in 0..4 {
            let value = f32::from_le_bytes(pixel[c * 4..c * 4 + 4].try_into().unwrap());
            // 各轴硬件权重至多差 1/256 texel，斜率的 L1 上界为 6/16。
            let bound = if i < 60 {
                2e-6
            } else {
                6. / (16. * 256.) + 2e-6
            };
            assert!(
                (value - expected[c] - offset).abs() <= bound,
                "pixel={i} channel={c}: {value} != {}",
                expected[c]
            );
        }
    }
}

fn check_lookup(bytes: &[u8], second: bool) {
    for (i, pixel) in bytes.as_chunks::<16>().0.iter().enumerate() {
        let p = if i < 60 {
            [(i % 3) as f32, (i / 3) as f32]
        } else {
            let uv = [i % 17, (i * 7) % 17].map(|v| v as f32 * (1.3 / 16.) - 0.15);
            [
                (uv[0] * 3. - 0.5).clamp(0., 2.),
                (uv[1] * 20. - 0.5).clamp(0., 19.),
            ]
        };
        let lo = p.map(|v| v as usize);
        let f = [p[0] - lo[0] as f32, p[1] - lo[1] as f32];
        let mut expected = [0.; 4];
        for corner in 0..4 {
            let x = (lo[0] + (corner & 1)).min(2);
            let y = (lo[1] + (corner >> 1)).min(19);
            let weight = (if corner & 1 == 0 { 1. - f[0] } else { f[0] })
                * (if corner & 2 == 0 { 1. - f[1] } else { f[1] });
            for (c, v) in texel(x + 3 * y, second).into_iter().enumerate() {
                expected[c] += weight * (v + 0.000013);
            }
        }
        for c in 0..4 {
            let value = f32::from_le_bytes(pixel[4 * c..4 * c + 4].try_into().unwrap());
            assert!(
                (value - expected[c]).abs() < 0.004,
                "lookup pixel={i} channel={c}: {value} != {}",
                expected[c]
            );
        }
    }
}

#[test]
#[ignore = "requires Vulkan RT, validation layers and slangc"]
fn tables_preserve_axes_filtering_scalars_and_inflight_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shader_tables.spv");
    assert!(
        Command::new(std::env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()))
            .args([
                "tests/shader_tables.slang",
                "-target",
                "spirv",
                "-profile",
                "spirv_1_5",
                "-emit-spirv-directly",
                "-fvk-use-entrypoint-name",
                "-O3",
                "-o"
            ])
            .arg(&out)
            .status()?
            .success()
    );
    let spv = fs::read(out)?;
    let mut gpu = RayDispatch::new_instanced(
        None,
        PhysicalSize::new(1024, 1),
        true,
        TriangleScene {
            triangles: &[],
            storage: &[0; 16],
        },
        &[],
        RayProgram {
            callables: &[],
            raygen: &spv,
            miss: &spv,
            closest_hit: &spv,
            specialization: &[],
            debug_info: false,
        },
        None,
        4,
        RayOutput::Hdr(None),
    )?;
    // 奇数个 f32 的上传不能破坏后续 HALF4 copy 的 8B 对齐。
    let scalars: Vec<_> = (0..257).map(|i| (i as f32 / 255.).powf(2.4)).collect();
    let table = |second| {
        (0..60)
            .flat_map(|i| texel(i, second))
            .flat_map(|v| half::f16::from_f32(v).to_le_bytes())
            .collect::<Vec<_>>()
    };
    gpu.set_shader_tables(&scalars, [3, 4, 5], &table(false))?;
    let spectral = |second| {
        (0..60)
            .flat_map(|i| texel(i, second))
            .flat_map(|v| (v + 0.000013_f32).to_le_bytes())
            .collect::<Vec<_>>()
    };
    gpu.set_spectrum_tables(
        &scalars,
        [3, 4, 5],
        &spectral(false),
        ([3, 20], &spectral(false)),
    )?;
    gpu.submit(&4u32.to_le_bytes())?;
    check_lookup(&gpu.read_hdr()?, false);
    gpu.submit(&0u32.to_le_bytes())?;
    for (i, p) in gpu.read_hdr()?.as_chunks::<16>().0.iter().enumerate() {
        assert_eq!(
            f32::from_le_bytes(p[..4].try_into().unwrap()),
            scalars[i & 255]
        );
    }
    gpu.submit(&1u32.to_le_bytes())?;
    gpu.set_shader_tables(&scalars, [3, 4, 5], &table(true))?;
    check(&gpu.read_hdr()?, false, 0.);
    gpu.submit(&1u32.to_le_bytes())?;
    check(&gpu.read_hdr()?, true, 0.);
    assert!(gpu.set_shader_tables(&scalars, [3, 4, 5], &[0; 8]).is_err());
    gpu.submit(&1u32.to_le_bytes())?;
    check(&gpu.read_hdr()?, true, 0.);
    gpu.submit(&2u32.to_le_bytes())?;
    for (i, p) in gpu.read_hdr()?.as_chunks::<16>().0.iter().enumerate() {
        assert_eq!(
            f32::from_le_bytes(p[..4].try_into().unwrap()),
            scalars[i & 255]
        );
    }
    gpu.submit(&3u32.to_le_bytes())?;
    gpu.set_spectrum_tables(
        &scalars,
        [3, 4, 5],
        &spectral(true),
        ([3, 20], &spectral(true)),
    )?;
    check(&gpu.read_hdr()?, false, 0.000013);
    gpu.submit(&3u32.to_le_bytes())?;
    check(&gpu.read_hdr()?, true, 0.000013);
    assert!(
        gpu.set_spectrum_tables(&scalars, [3, 4, 5], &[0; 16], ([3, 20], &spectral(true)))
            .is_err()
    );
    gpu.submit(&3u32.to_le_bytes())?;
    check(&gpu.read_hdr()?, true, 0.000013);
    gpu.submit(&4u32.to_le_bytes())?;
    check_lookup(&gpu.read_hdr()?, true);
    assert!(
        gpu.set_spectrum_tables(&scalars, [3, 4, 5], &spectral(true), ([3, 20], &[0; 16]))
            .is_err()
    );
    gpu.submit(&4u32.to_le_bytes())?;
    check_lookup(&gpu.read_hdr()?, true);
    gpu.close()?;
    Ok(())
}
