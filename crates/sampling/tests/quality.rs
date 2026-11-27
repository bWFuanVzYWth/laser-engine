//! 从生产模块读取八组完整的 64 点集，比较样本域频谱和二维 L2 星偏差。
use std::{error::Error, path::Path, sync::mpsc};

const SAMPLES: usize = 64;
const SETS: usize = 8;
type Point = [f64; 2];

fn dispatch(
    shader: &str,
    groups: [u32; 2],
    records: usize,
) -> Result<Vec<[u32; 4]>, Box<dyn Error>> {
    let compiled = shader_build::compiler(Path::new(env!("OUT_DIR")))
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join(shader),
        )
        .args([
            "-I",
            sampling::SHADER_DIR,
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
    let size = (records * 16) as u64;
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
        .as_chunks::<16>()
        .0
        .iter()
        .map(|record| {
            record
                .as_chunks::<4>()
                .0
                .try_into()
                .map(|words: &[[u8; 4]; 4]| words.map(u32::from_le_bytes))
        })
        .collect::<Result<_, _>>()?)
}

#[test]
fn cycles_matches_upstream() -> Result<(), Box<dyn Error>> {
    // 本地 Blender 0dc747e6a92 原始 Pure 的 48 点排布参考值。
    let rows = dispatch("cycles.slang", [1, 1], 2)?;
    assert_eq!(rows[0], [1050346895, 1047281425, 1046307599, 0]);
    assert_eq!(rows[1], [1055516230, 1063663660, 1034791860, 0]);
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
    let records: Vec<_> = dispatch(
        "points.slang",
        [SAMPLES as u32 / 64, SETS as u32],
        SAMPLES * SETS,
    )?
    .into_iter()
    .map(|row| row.map(f32::from_bits))
    .collect();
    assert_eq!(records.len(), SAMPLES * SETS);
    let mut means = [[0.0; 3]; 2];
    for set in records.chunks_exact(SAMPLES) {
        for (method, metrics) in means.iter_mut().enumerate() {
            let points: Vec<Point> = set
                .iter()
                .map(|row| {
                    assert!(row.iter().all(|v| (0.0..1.0).contains(v)));
                    [row[2 * method].into(), row[2 * method + 1].into()]
                })
                .collect();
            if method == 0 {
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
            }
            metrics[0] += discrepancy(&points) / SETS as f64;
            metrics[1] += band_power(&points, 0, 4) / SETS as f64;
            metrics[2] += band_power(&points, 4, 12) / SETS as f64;
        }
    }
    let [sobol, pcg] = means;
    println!(
        "mean L2 star discrepancy and band powers (0,4], (4,12]: Cycles Pure {sobol:.5?}, PCG4D {pcg:.5?}"
    );
    assert!(sobol[0] < pcg[0] * 0.5, "L2 star discrepancy: {means:?}");
    assert!(
        sobol[1] < 0.25 && sobol[1] < pcg[1] * 0.5,
        "low-frequency power: {means:?}"
    );
    Ok(())
}
