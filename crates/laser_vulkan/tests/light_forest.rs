use laser_vulkan::{
    InstanceTransforms, LightQuad, RayDispatch, RayOutput, RayProgram, Translation, TriangleScene,
};
use std::{fs, path::Path, process::Command};
use winit::dpi::PhysicalSize;

#[test]
#[ignore = "requires Vulkan RT, validation layers and slangc"]
fn forward_and_reverse_match_across_emitter_publications() -> Result<(), Box<dyn std::error::Error>>
{
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("light_forest.spv");
    assert!(
        Command::new(std::env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()))
            .args([
                "tests/light_forest.slang",
                "-I",
                "../light_tree/shaders",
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
        PhysicalSize::new(4096, 1),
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
        RayOutput::Rgba8,
    )?;
    let sample = |gpu: &mut RayDispatch, lit: bool| -> laser_vulkan::Result<Vec<u8>> {
        gpu.submit(&[0; 4])?;
        let image = gpu.read_display()?;
        assert!(
            image
                .chunks_exact(4)
                .all(|p| p[1] == u8::from(lit) * 255 && p[2] == 255)
        );
        Ok(image.chunks_exact(4).map(|p| p[0]).collect())
    };
    sample(&mut gpu, false)?;
    // 非二次幂数量且超过工作组，覆盖 Morton 合并排序和不等长的中分子树。
    let lights: Vec<_> = (0..73)
        .map(|i| {
            let x = (i % 7) as f32;
            let y = (i / 7) as f32;
            // 让叶对同时覆盖内联共享半径和两个不同半径的回读。
            let width = if i % 3 == 0 { 0.5 } else { 1. };
            LightQuad {
                quad: i,
                user_data: i + 321,
                power: 1. + x,
                vertices: [
                    [x, y, 0.],
                    [x + width, y, 0.],
                    [x + width, y + 1., 0.],
                    [x, y + 1., 0.],
                ],
            }
        })
        .collect();
    let points: Vec<_> = lights.iter().map(|q| q.vertices).collect();
    let g = gpu.build_quads(&points, &[0; 16])?;
    gpu.set_geometry_lights(g, &lights)?;
    gpu.replace_translations(
        &[&g],
        &[Translation {
            template: 0,
            offset: [0.; 3],
        }],
    )?;
    assert!(sample(&mut gpu, true)?.iter().all(|&id| id == 0));
    let mut templates = gpu.begin_templates();
    let slot = templates.build_template(&points, &[0; 16])?;
    templates.set_lights(slot, &lights.iter().step_by(2).copied().collect::<Vec<_>>())?;
    let sparse = templates.build_template(&points, &[0; 16])?;
    templates.set_lights(
        sparse,
        &lights.iter().step_by(5).copied().collect::<Vec<_>>(),
    )?;
    templates.install_preserving_static()?;
    assert!(sample(&mut gpu, true)?.iter().all(|&id| id == 0));
    let actors = [
        Translation {
            template: slot,
            offset: [0.; 3],
        },
        Translation {
            template: slot,
            offset: [0., 0., 0.5],
        },
    ];
    let poses = InstanceTransforms {
        translations: &actors,
        ..Default::default()
    };
    gpu.replace_dynamic_lit(poses, &[0; 16], &[0., 2.])?;
    let groups = sample(&mut gpu, true)?;
    assert!(groups.contains(&0) && groups.contains(&2) && !groups.contains(&1));
    // 同帧提交新前缀和姿态必须与分开提交得到相同的实例编号和发光权重。
    let prefix = [Translation {
        template: 0,
        offset: [0.; 3],
    }];
    gpu.replace_translations_and_dynamic(&[&g], &prefix, poses, &[0; 16], &[0., 2.])?;
    assert_eq!(sample(&mut gpu, true)?, groups);
    // 在新 TLAS 录制后拒绝非法发光倍率，旧发布仍可完整采样。
    assert!(
        gpu.replace_translations_and_dynamic(&[], &[], poses, &[0; 16], &[-1., 2.])
            .is_err()
    );
    assert_eq!(sample(&mut gpu, true)?, groups);
    gpu.replace_dynamic_lit(poses, &[0; 16], &[0., 0.])?;
    assert!(sample(&mut gpu, true)?.iter().all(|&id| id == 0));
    gpu.replace_instances(&[])?;
    sample(&mut gpu, false)?;
    // 非零起点、目录空洞及稀疏回退，验证相似变换与镜像非均匀仿射两条距离路径。
    let poses = InstanceTransforms {
        similarities: &[laser_vulkan::SimilarityInstance {
            template: slot,
            offset: [0., 0., 1.],
            rotation: [0., 0., 1., 0.],
            scale: 2.,
        }],
        affines: &[laser_vulkan::AffineInstance {
            template: sparse,
            offset: [0., 0., 1.],
            basis: [-1., 0., 0., 0., 2., 0., 0., 0., 1.],
        }],
        ..Default::default()
    };
    gpu.replace_dynamic(poses, &[0; 16])?;
    let groups = sample(&mut gpu, true)?;
    assert!(groups.contains(&0) && groups.contains(&1));
    let mut next = gpu.begin_templates();
    next.build_template(&points, &[0; 16])?;
    next.install_preserving_static()?;
    sample(&mut gpu, false)?;
    gpu.close()?;
    Ok(())
}
