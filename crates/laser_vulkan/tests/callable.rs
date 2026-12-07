use laser_vulkan::{CallableShader, RayDispatch, RayOutput, RayProgram, TriangleScene};
use std::{fs, path::Path, process::Command};
use winit::dpi::PhysicalSize;

#[test]
#[ignore = "requires Vulkan RT, validation layers and slangc"]
fn shared_callable_records_survive_hit_specialization_and_different_payloads()
-> Result<(), Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("callable.spv");
    let status = Command::new(std::env::var_os("SLANGC").unwrap_or_else(|| "slangc".into()))
        .arg("tests/callable.slang")
        .args([
            "-target",
            "spirv",
            "-profile",
            "spirv_1_5",
            "-emit-spirv-directly",
            "-fvk-use-entrypoint-name",
            "-o",
        ])
        .arg(&path)
        .status()?;
    assert!(status.success());
    let code = fs::read(path)?;
    let callables = [
        CallableShader {
            spirv: &code,
            entry: c"add",
        },
        CallableShader {
            spirv: &code,
            entry: c"expand",
        },
    ];
    let rows = [[0u32], [1], [2]];
    for count in [1, 2, 3] {
        let mut gpu = RayDispatch::new_instanced(
            None,
            PhysicalSize::new(4, 2),
            true,
            TriangleScene {
                triangles: &[],
                storage: &[0; 16],
            },
            &[],
            RayProgram {
                callables: &callables,
                raygen: &code,
                miss: &code,
                closest_hit: &code,
                specialization: &[],
                debug_info: false,
            }
            .with_hit_constants(&rows[..count]),
            None,
            16,
            RayOutput::Rgba8,
        )?;
        gpu.submit(bytemuck::cast_slice(&[4u32, 109, 0, 0]))?;
        let pixels = gpu.read_display()?;
        assert_eq!(pixels.len(), 32);
        for pixel in pixels.chunks_exact(4) {
            assert_eq!(pixel, &[11, 7, 109, 255]);
        }
        gpu.close()?;
    }
    Ok(())
}
