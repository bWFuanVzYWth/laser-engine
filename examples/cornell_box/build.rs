use std::{env, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let modules = [
        (laser_engine::pt::SHADER_DIR, "pt"),
        (laser_engine::sampling::SHADER_DIR, "sampling"),
        (laser_engine::color::SHADER_DIR, "color"),
        (laser_engine::drt::SHADER_DIR, "drt"),
        (laser_engine::shader_math::SHADER_DIR, "math"),
        (laser_engine::brdf::SHADER_DIR, "brdf"),
    ];
    let out = shader_build::output_dir(&modules)?;
    println!("cargo:rustc-check-cfg=cfg(shader_debug_info)");
    if shader_build::emits_debug_info(&out) {
        println!("cargo:rustc-cfg=shader_debug_info");
    }
    println!("cargo:rerun-if-env-changed=SPIRV_VAL");

    for (output_name, name, stage) in [
        ("raygen_cycles_pure", "raygen_main", "raygeneration"),
        ("raygen_pcg4d", "raygen_main", "raygeneration"),
        ("miss_main", "miss_main", "miss"),
        ("closest_hit_main", "closest_hit_main", "closesthit"),
    ] {
        let output = format!("{output_name}.spv");
        let mut options = vec!["-emit-spirv-directly", "-I", "shaders"];
        if output_name == "raygen_cycles_pure" {
            options.push("-DCYCLES_PURE=1");
        }
        for (dir, _) in modules {
            options.extend(["-I", dir]);
        }
        shader_build::compile_entry(
            &out,
            "shaders/cornell_box.slang",
            name,
            stage,
            "spirv_1_5",
            &options,
            &output,
        )?;
        // 可选的 SPIR-V 规范验证；不要求用户必须安装这个工具。
        if let Some(validator) = env::var_os("SPIRV_VAL") {
            let status = Command::new(validator)
                .args(["--target-env", "vulkan1.2"])
                .arg(out.join(&output))
                .status()
                .map_err(|error| format!("无法启动 SPIRV_VAL（{error}）"))?;
            if !status.success() {
                return Err(format!("SPIR-V 验证失败：{name}").into());
            }
        }
    }
    Ok(())
}
