use std::{env, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    shader_build::configure_native_link();
    let modules = [
        (offline_pt::SHADER_DIR, "offline_pt"),
        (vcm::SHADER_DIR, "vcm"),
        (ray_geometry::SHADER_DIR, "ray_geometry"),
        (laser_engine::sampling::SHADER_DIR, "sampling"),
        (laser_engine::shader_math::SHADER_DIR, "math"),
        (laser_engine::brdf::SHADER_DIR, "brdf"),
    ];
    let out = shader_build::output_dir(&modules)?;
    println!(
        "cargo:rerun-if-changed={}",
        laser_engine::openpbr::SHADER_DIR
    );
    println!("cargo:rerun-if-changed={}", laser_engine::color::SHADER_DIR);
    println!("cargo:rerun-if-changed={}", vcm::SHADER_SOURCE_DIR);
    println!("cargo:rerun-if-env-changed=SPIRV_VAL");

    let mut options = vec!["-emit-spirv-directly", "-I", "shaders"];
    for (dir, _) in modules {
        options.extend(["-I", dir]);
    }
    options.extend([
        "-I",
        laser_engine::openpbr::SHADER_DIR,
        "-I",
        laser_engine::color::SHADER_DIR,
        "-I",
        vcm::SHADER_SOURCE_DIR,
    ]);
    let source = "shaders/spectral_caustics.slang";
    for (name, stage) in [
        ("raygen_main", "raygeneration"),
        ("miss_main", "miss"),
        ("closest_hit_main", "closesthit"),
    ] {
        let output = format!("{name}.spv");
        shader_build::compile_entry(&out, source, name, stage, "spirv_1_5", &options, &output)?;
        validate(&out, &output)?;
    }
    for (define, output) in [
        ("-DVCM_EMIT=1", "vcm_emit.spv"),
        ("-DVCM_GATHER=1", "vcm_gather.spv"),
    ] {
        let mut variant_options = options.clone();
        variant_options.push(define);
        shader_build::compile_entry(
            &out,
            source,
            "raygen_main",
            "raygeneration",
            "spirv_1_5",
            &variant_options,
            output,
        )?;
        validate(&out, output)?;
    }
    Ok(())
}

fn validate(out: &std::path::Path, name: &str) -> shader_build::Result<()> {
    if let Some(validator) = env::var_os("SPIRV_VAL") {
        let status = Command::new(validator)
            .args(["--target-env", "vulkan1.2"])
            .arg(out.join(name))
            .status()
            .map_err(|error| format!("failed to launch SPIRV_VAL ({error})"))?;
        if !status.success() {
            return Err(format!("SPIR-V validation failed: {name}").into());
        }
    }
    Ok(())
}
