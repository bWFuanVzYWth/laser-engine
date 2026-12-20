//! 从生产模块读取八组完整的 64 点集，比较样本域频谱和二维 L2 星偏差。
use std::{error::Error, path::Path, sync::mpsc};

const SAMPLES: usize = 64;
const SETS: usize = 8;
type Point = [f64; 2];

fn dispatch<const N: usize>(
    shader: &str,
    groups: [u32; 2],
    records: usize,
) -> Result<Vec<[u32; N]>, Box<dyn Error>> {
    let compiled = shader_build::compiler()
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join(shader),
        )
        .args([
            "-I",
            sampling::SHADER_DIR,
            "-I",
            color::SHADER_DIR,
            "-entry",
            "main",
            "-target",
            "spirv",
            "-profile",
            "spirv_1_5",
            "-emit-spirv-directly",
        ])
        .output()?;
    if !compiled.status.success() {
        return Err(String::from_utf8_lossy(&compiled.stderr)
            .into_owned()
            .into());
    }
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("sampling quality test"),
        source: wgpu::util::make_spirv(&compiled.stdout),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = (records * N * 4) as u64;
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let readback = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
    let entries = [wgpu::BindGroupEntry {
        binding: 0,
        resource: output.as_entire_binding(),
    }];
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(groups[0], groups[1], 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device.poll(wgpu::PollType::wait_indefinitely())?;
    rx.recv()??;
    let view = readback.slice(..).get_mapped_range()?;
    Ok(view
        .chunks_exact(N * 4)
        .map(|record| {
            record
                .as_chunks::<4>()
                .0
                .try_into()
                .map(|words: &[[u8; 4]; N]| words.map(u32::from_le_bytes))
        })
        .collect::<Result<_, _>>()?)
}

#[test]
fn cycles_matches_upstream() -> Result<(), Box<dyn Error>> {
    // 本地 Blender 0dc747e6a92 原始 Pure 的 48 点排布参考值。
    let rows = dispatch::<4>("cycles.slang", [1, 1], 2)?;
    assert_eq!(rows[0][..3], [1050346895, 1047281425, 1046307599]);
    assert_eq!(rows[1][..3], [1055516230, 1063663660, 1034791860]);
    for [_, _, continuous, bits] in rows {
        assert_eq!(
            (bits as f32 * (1.0 / 4294967808.0_f32)).to_bits(),
            continuous
        );
    }
    Ok(())
}

// 对所有以原点为角点的矩形积分，使用二维 L2 星偏差的闭式公式。
fn discrepancy(points: &[Point]) -> f64 {
    let n = points.len() as f64;
    let linear: f64 = points
        .iter()
        .map(|&[x, y]| (1.0 - x * x) * (1.0 - y * y))
        .sum();
    let pairs: f64 = points
        .iter()
        .flat_map(|&[x, y]| {
            points
                .iter()
                .map(move |&[u, v]| (1.0 - x.max(u)) * (1.0 - y.max(v)))
        })
        .sum();
    (1.0 / 9.0 - linear / (2.0 * n) + pairs / (n * n)).sqrt()
}

// 非零整数空间频率的结构因子 |Σ exp(i k·x)|²/N；独立均匀点的期望为 1。
fn band_power(points: &[Point], inner: i32, outer: i32) -> f64 {
    let mut sum = 0.0;
    let mut modes = 0;
    for kx in 0..=outer {
        for ky in -outer..=outer {
            let radius2 = kx * kx + ky * ky;
            if radius2 <= inner * inner || radius2 > outer * outer || (kx == 0 && ky < 0) {
                continue;
            }
            let (mut real, mut imag) = (0.0, 0.0);
            for &[x, y] in points {
                let angle = std::f64::consts::TAU * (f64::from(kx) * x + f64::from(ky) * y);
                let (sin, cos) = angle.sin_cos();
                real += cos;
                imag += sin;
            }
            sum += (real * real + imag * imag) / points.len() as f64;
            modes += 1;
        }
    }
    sum / f64::from(modes)
}

#[test]
fn complete_nets_have_low_discrepancy_and_low_frequency_power() -> Result<(), Box<dyn Error>> {
    let records: Vec<_> = dispatch::<2>(
        "points.slang",
        [SAMPLES as u32 / 64, SETS as u32],
        SAMPLES * SETS,
    )?
    .into_iter()
    .map(|row| row.map(f32::from_bits))
    .collect();
    assert_eq!(records.len(), SAMPLES * SETS);
    let mut means = [0.0; 3];
    for set in records.chunks_exact(SAMPLES) {
        let points: Vec<Point> = set
            .iter()
            .map(|&row| {
                assert!(row.iter().all(|v| (0.0..1.0).contains(v)));
                row.map(f64::from)
            })
            .collect();
        // 面积 1/64 的每个二进制基本矩形恰好包含一个点。
        for x_bits in 0..=SAMPLES.ilog2() {
            let nx = 1 << x_bits;
            let ny = SAMPLES / nx;
            let mut occupied = [false; SAMPLES];
            for &[x, y] in &points {
                let cell = (y * ny as f64) as usize * nx + (x * nx as f64) as usize;
                assert!(
                    !occupied[cell],
                    "duplicate sample in {nx}x{ny} stratum {cell}"
                );
                occupied[cell] = true;
            }
        }
        means[0] += discrepancy(&points) / SETS as f64;
        means[1] += band_power(&points, 0, 4) / SETS as f64;
        means[2] += band_power(&points, 4, 12) / SETS as f64;
    }
    println!("Sobol L2 star discrepancy and band powers (0,4], (4,12]: {means:.5?}");
    // 二维独立均匀点的期望平方偏差为 ∫xy(1−xy)/N = 5/(36N)。
    assert!(means[0] < 0.5 * (5.0 / (36 * SAMPLES) as f64).sqrt());
    assert!(means[1] < 0.25);
    Ok(())
}

#[test]
fn sequence_identity_and_strata() -> Result<(), Box<dyn Error>> {
    const COUNT: usize = 1 << 19;
    let rows = dispatch::<4>("sequence.slang", [COUNT as u32 / 64, 1], COUNT + 192)?;
    let (controls, rest) = rows.split_at(64);
    let (replay, rest) = rest.split_at(64);
    let (shared, points) = rest.split_at(64);

    // Blender 0dc747e6a92 的第三维以 1、3 开头。检查所有基向量即可覆盖线性变换。
    let mut columns = [1u32; 32];
    columns[1] = 3;
    for i in 2..32 {
        columns[i] = columns[i - 1] ^ columns[i - 2] ^ (columns[i - 2] << 2);
    }
    for (i, &[column, frame, legacy, _]) in controls.iter().enumerate() {
        assert_eq!(column, columns[i % 32]);
        assert_eq!(frame, legacy);
    }
    assert!(controls.iter().zip(points).any(|(a, b)| a[3] != b[3]));
    // 旧组长 64 时这两个区间整组重放。浮点输出允许个别重合。
    assert!(replay.iter().any(|p| p[..2] != p[2..]));

    // 检查原始位的幂次前缀。联合三维只对 4×4×4 检查等量，不推广到任意长宽比。
    for net in [&points[..64], shared] {
        let mut bins = [0; 64];
        let mut paths = [0; 64];
        for &[x, y, z, w] in net {
            bins[((x >> 30) * 16 + (y >> 30) * 4 + (z >> 30)) as usize] += 1;
            paths[(w >> 26) as usize] += 1;
        }
        assert_eq!(bins, [1; 64]);
        assert_eq!(paths, [1; 64]);
    }
    for bits in 1..=COUNT.ilog2() {
        let n = 1 << bits;
        let mut seen = vec![0u8; n];
        for point in &points[..n] {
            for (axis, word) in point.iter().enumerate() {
                seen[(word >> (32 - bits)) as usize] |= 1 << axis;
            }
        }
        assert!(seen.iter().all(|&mask| mask == 15), "prefix {n}");
    }
    Ok(())
}

#[test]
fn wavelength_grids_have_a_shared_offset() -> Result<(), Box<dyn Error>> {
    const SIDE: usize = 256;
    const COUNT: usize = SIDE * SIDE;
    let records = dispatch::<4>("wavelengths.slang", [COUNT as u32 / 64, 1], 3 * COUNT)?;
    let points = records.as_chunks::<3>().0;
    // 24 位定点网格。排序后相邻点的间隔必须精确相等，单纯统计分箱会漏掉层内抖动。
    let grid = |values: &mut Vec<u32>| {
        values.sort_unstable();
        let step = (1 << 24) / values.len() as u32;
        assert!(values[0] < step);
        for (i, &value) in values.iter().enumerate() {
            assert_eq!(value, values[0] + i as u32 * step);
        }
    };
    let key = |bits| {
        let u = f32::from_bits(bits);
        assert!((0.0..1.0).contains(&u));
        let scaled = u * 16777216.0;
        assert_eq!(scaled.fract(), 0.);
        scaled as u32
    };
    let mut integral = 0.;
    for (i, &[packet, _, [single, _, nm, inv_pdf]]) in points.iter().enumerate() {
        assert_eq!(single, packet[i % 4]);
        assert!((400.0..=700.0).contains(&f32::from_bits(nm)));
        integral += f64::from(f32::from_bits(inv_pdf));
    }
    // 在 400..700 nm 上积分常数一，检查条件密度的区间质量。
    assert!((integral / COUNT as f64 - 300.).abs() < 0.02);
    for k in 0..=COUNT.ilog2() {
        let prefix = &points[..1 << k];
        grid(&mut prefix.iter().flat_map(|p| p[0].map(key)).collect());
        grid(&mut prefix.iter().map(|p| key(p[2][1])).collect());
    }
    for side in [2, 4, 8, 16, 32, 64, 128, SIDE] {
        for band in points.chunks_exact(SIDE * side) {
            for x in (0..SIDE).step_by(side) {
                let tile = band.chunks_exact(SIDE).flat_map(|row| &row[x..x + side]);
                grid(&mut tile.flat_map(|p| p[1].map(key)).collect());
            }
        }
    }
    Ok(())
}
