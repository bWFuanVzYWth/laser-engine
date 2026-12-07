use laser_vulkan::{
    OpacityMap, RayDispatch, RayGeometry, RayOutput, RayProgram, Translation, TriangleScene,
};
use std::{fs, path::Path, process::Command};
use winit::dpi::PhysicalSize;

#[test]
#[ignore = "requires Vulkan RT, VK_EXT_opacity_micromap, validation layers and slangc"]
fn mixed_sided_instances_match_software_alpha_and_hit_kind()
-> Result<(), Box<dyn std::error::Error>> {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("micromap.spv");
    let compiled = Command::new(std::env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()))
        .arg("tests/micromap.slang")
        .args([
            "-target",
            "spirv",
            "-profile",
            "spirv_1_5",
            "-emit-spirv-directly",
            "-fvk-use-entrypoint-name",
            "-o",
        ])
        .arg(&target)
        .status()?;
    assert!(compiled.success());
    let code = fs::read(target)?;
    let keys = [[71, 149], [213, 38]];
    let program = || {
        RayProgram {
            callables: &[],
            raygen: &code,
            closest_hit: &code,
            miss: &code,
            specialization: &[],
            debug_info: false,
        }
        .with_hit_constants(&keys)
    };
    let quad = [[[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]]];
    let mut reference = None;
    for hardware in [false, true] {
        let mut gpu = RayDispatch::new_instanced_with_micromap(
            None,
            PhysicalSize::new(32, 16),
            true,
            TriangleScene {
                triangles: &[],
                storage: &[0; 8],
            },
            &[],
            program(),
            Some(&code),
            4,
            RayOutput::Rgba8,
            hardware.then(|| (program(), code.as_slice())),
        )?;
        let ids: [RayGeometry; 2] = if hardware {
            assert!(gpu.micromap_limits().is_some());
            // 左半透明、右半有覆盖。第二个图中的覆盖纹素走四值 unknown。
            gpu.set_opacity_maps(&[
                OpacityMap {
                    level: 1,
                    four_state: false,
                    data: &[0b1110],
                },
                OpacityMap {
                    level: 1,
                    four_state: true,
                    data: &[0b00_11_00_00],
                },
            ])?;
            [
                gpu.build_quads_with_micromap_sided(&quad, &[0; 8], &[0, 1], true)?,
                gpu.build_quads_with_micromap(&quad, &[0; 8], &[0, 1])?,
            ]
        } else {
            [
                gpu.build_quads_with_opacity(&quad, &[0; 8], false)?,
                gpu.build_quads_with_opacity(&quad, &[0; 8], false)?,
            ]
        };
        gpu.set_geometry_hit_record(ids[1], 1)?;
        assert!(gpu.set_geometry_hit_record(ids[1], 2).is_err());
        gpu.replace_translations(
            &[&ids[0], &ids[1]],
            &[
                Translation {
                    template: 0,
                    offset: [0.; 3],
                },
                Translation {
                    template: 1,
                    offset: [1., 0., 0.],
                },
            ],
        )?;
        // 已发布的 BLAS 在跨越 OMM 资源代交接后仍可遍历。
        if hardware {
            gpu.set_opacity_maps(&[])?;
        } else {
            // 第二个范围出错时，第一个 BLAS 已录制。撤回候选的上传和命令后仍能绘制旧场景。
            let placement = |triangles| laser_vulkan::TriangleInstance {
                triangles,
                transform: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.],
            };
            assert!(
                gpu.replace_scene(
                    TriangleScene {
                        triangles: &[[[0.; 4]; 3]],
                        storage: &[0; 16]
                    },
                    &[placement(0..1), placement(1..2)],
                )
                .is_err()
            );
            let mut unused = gpu.begin_templates();
            unused.build_template(&quad, &[0; 8])?;
            drop(unused);
        }
        gpu.submit(&[0; 4])?;
        let image = gpu.read_display()?;
        // CPU 实例入口通过负行列式变换镜像局部坐标，仍保持 HitKind 与硬件裁背的一致性。
        let mirror = |x| [-1., 0., 0., x, 0., 1., 0., 0., 0., 0., 1., 0.];
        gpu.replace_instances(&[(&ids[0], mirror(1.)), (&ids[1], mirror(2.))])?;
        if !hardware {
            // 跳帧仍能完成准备；下一次绘制使用同一份镜像场景。
            gpu.skip_frame()?;
        }
        gpu.submit(&[0; 4])?;
        let mirrored = gpu.read_display()?;
        gpu.close()?;
        for pixels in [&image, &mirrored] {
            for (index, pixel) in pixels.chunks_exact(4).enumerate() {
                if pixel[0] != 0 {
                    assert_eq!(&pixel[1..3], &keys[(index % 32) / 16].map(|n| n as u8));
                }
            }
        }
        if let Some((expected, reflected)) = &reference {
            assert_eq!(&image, expected);
            assert_eq!(&mirrored, reflected);
        } else {
            let count = |value| {
                image
                    .chunks_exact(4)
                    .filter(|rgba| rgba[0] == value)
                    .count()
            };
            assert_eq!(count(255), 128); // 两个实例的正面
            assert_eq!(count(102), 64); // 仅双面实例的背面
            reference = Some((image, mirrored));
        }
    }
    Ok(())
}
