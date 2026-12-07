//! 每次计时等到 GPU 完成。建树含上传和分配，实体移动含实际 TLAS 发布；查询复用驻留树。
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use laser_vulkan::{
    InstanceTransforms, LightQuad, RayDispatch, RayOutput, RayProgram, Translation, TriangleScene,
};
use std::{fs, path::Path, process::Command, time::Duration};
use winit::dpi::PhysicalSize;

fn shaders() -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bench-light-tree.spv");
    let status = Command::new(std::env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()))
        .arg(root.join("benches/sample_world.slang"))
        .arg("-I")
        .arg(root.join("../light_tree/shaders"))
        .args([
            "-target",
            "spirv",
            "-profile",
            "spirv_1_5",
            "-emit-spirv-directly",
            "-fvk-use-entrypoint-name",
            "-O3",
            "-o",
        ])
        .arg(&out)
        .status()
        .unwrap();
    assert!(status.success());
    fs::read(out).unwrap()
}

fn bench(c: &mut Criterion) {
    let code = shaders();
    let mut gpu = RayDispatch::new_instanced_with_micromap(
        None,
        PhysicalSize::new(256, 256),
        false,
        TriangleScene {
            triangles: &[],
            storage: &[0; 16],
        },
        &[],
        RayProgram {
            callables: &[],
            raygen: &code,
            miss: &code,
            closest_hit: &code,
            specialization: &[],
            debug_info: false,
        },
        None,
        4,
        RayOutput::Rgba8,
        None,
    )
    .unwrap();
    let lights: Vec<_> = (0..4096)
        .map(|i| {
            let x = (i % 16) as f32;
            let y = (i / 16 % 16) as f32;
            let z = (i / 256) as f32;
            LightQuad {
                quad: i,
                user_data: 0,
                power: 1.,
                vertices: [
                    [x, y, z],
                    [x + 0.5, y, z],
                    [x + 0.5, y + 0.5, z],
                    [x, y + 0.5, z],
                ],
            }
        })
        .collect();
    let points: Vec<_> = lights.iter().map(|q| q.vertices).collect();
    let geometry = gpu
        .build_quads_with_opacity(&points, &[0; 16], true)
        .unwrap();
    let mut group = c.benchmark_group("light_tree/region_rebuild");
    for n in [64, 4096] {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_function(n.to_string(), |b| {
            b.iter(|| gpu.set_geometry_lights(geometry, &lights[..n]).unwrap())
        });
    }
    group.finish();

    // 64 个静态区块共享只读模板，使用离散位置并复用其底层树。动态实体只更新姿态。
    gpu.set_geometry_lights(geometry, &lights[..64]).unwrap();
    let placements: Vec<_> = (0..64)
        .map(|i| Translation {
            template: 0,
            offset: [(i % 8 * 32) as f32, (i / 8 * 32) as f32, 0.],
        })
        .collect();
    gpu.replace_translations(&[&geometry], &placements).unwrap();
    let mut templates = gpu.begin_templates();
    let slot = templates.build_template(&points[..4], &[0; 16]).unwrap();
    templates.set_lights(slot, &lights[..4]).unwrap();
    templates.install().unwrap();
    let mut actors: Vec<_> = (0..128)
        .map(|i| Translation {
            template: slot,
            offset: [(i % 16 * 9) as f32, (i / 16 * 10) as f32, 2.],
        })
        .collect();
    c.bench_function("light_tree/move_128_entities_with_64_regions", |b| {
        b.iter(|| {
            for actor in &mut actors {
                actor.offset[2] = 5. - actor.offset[2];
            }
            gpu.replace_dynamic(
                InstanceTransforms {
                    translations: &actors,
                    ..Default::default()
                },
                &[0; 16],
            )
            .unwrap();
        })
    });
    let mut query = c.benchmark_group("light_tree/resident_sample");
    query.throughput(Throughput::Elements(256 * 256));
    query.bench_function("65536_receivers", |b| {
        b.iter(|| {
            gpu.submit(&[0; 4]).unwrap();
            gpu.wait_for_frame().unwrap();
        })
    });
    query.finish();
    gpu.submit(&[0; 4]).unwrap();
    assert!(
        gpu.read_display()
            .unwrap()
            .chunks_exact(4)
            .all(|p| p[2] == 255)
    );

    // 各区块拥有独立的几何、灯树和叶数据。百万面工作集覆盖大视距地形的离散读取。
    gpu.clear_geometry().unwrap();
    let mut regions = Vec::with_capacity(256);
    let mut placements = Vec::with_capacity(256);
    for i in 0..256 {
        let region = gpu
            .build_quads_with_opacity(&points, &[0; 16], true)
            .unwrap();
        gpu.set_geometry_lights(region, &lights).unwrap();
        regions.push(region);
        placements.push(Translation {
            template: i,
            offset: [(i % 16 * 16) as f32, (i / 16 * 16) as f32, 0.],
        });
    }
    gpu.replace_translations(&regions.iter().collect::<Vec<_>>(), &placements)
        .unwrap();
    gpu.resize(PhysicalSize::new(1024, 1024)).unwrap();
    let mut query = c.benchmark_group("light_tree/distinct_regions");
    query.throughput(Throughput::Elements(1024 * 1024));
    query.bench_function("256_regions_4096_lights", |b| {
        b.iter(|| {
            gpu.submit(&[0; 4]).unwrap();
            gpu.wait_for_frame().unwrap();
        })
    });
    query.finish();
    gpu.submit(&[0; 4]).unwrap();
    assert!(
        gpu.read_display()
            .unwrap()
            .chunks_exact(4)
            .all(|p| p[2] == 255)
    );
    gpu.close().unwrap();
}

criterion_group! {name=benches;config=Criterion::default().sample_size(20).warm_up_time(Duration::from_secs(1)).measurement_time(Duration::from_secs(2)); targets=bench}
criterion_main!(benches);
