use std::{env, process::Command};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let modules = [
        (offline_pt::SHADER_DIR, "offline_pt"),
        (laser_engine::pt::SHADER_DIR, "pt"),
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
    ]);
    compile(&out, "shaders/dispersion_prism.slang", "prism_", &options)?;
    for (define, output) in [
        ("-DSPPM_EMIT=1", "sppm_emit.spv"),
        ("-DSPPM_GATHER=1", "sppm_gather.spv"),
        ("-DVCM_EMIT=1", "vcm_emit.spv"),
        ("-DVCM_GATHER=1", "vcm_gather.spv"),
        ("-DVCM_EMIT=1 -DVCM_MORTON=1", "vcm_morton_emit.spv"),
        ("-DVCM_GATHER=1 -DVCM_RTNN=1", "vcm_rtnn_gather.spv"),
        ("-DSMS_PHOTON_EMIT=1", "guided_sms_emit.spv"),
        ("-DSMS_GUIDED=1", "guided_sms_camera.spv"),
    ] {
        let mut variant_options = options.clone();
        variant_options.extend(define.split_ascii_whitespace());
        shader_build::compile_entry(
            &out,
            "shaders/dispersion_prism.slang",
            "raygen_main",
            "raygeneration",
            "spirv_1_5",
            &variant_options,
            output,
        )?;
        validate(&out, output)?;
    }
    for (output, defines) in [
        ("sppm_sort.spv", ""),
        ("vcm_index.spv", "-DVCM_INDEX=1"),
        ("vcm_rtnn_index.spv", "-DVCM_INDEX=1 -DVCM_RTNN=1"),
    ] {
        let mut variant_options = options.clone();
        variant_options.extend(defines.split_ascii_whitespace());
        shader_build::compile_entry(
            &out,
            "shaders/sppm_sort.slang",
            "compute_main",
            "compute",
            "spirv_1_5",
            &variant_options,
            output,
        )?;
        validate(&out, output)?;
    }
    Ok(())
}

fn compile(
    out: &std::path::Path,
    source: &str,
    prefix: &str,
    options: &[&str],
) -> shader_build::Result<()> {
    for (name, stage) in [
        ("raygen_main", "raygeneration"),
        ("miss_main", "miss"),
        ("closest_hit_main", "closesthit"),
    ] {
        let output = format!("{prefix}{name}.spv");
        shader_build::compile_entry(out, source, name, stage, "spirv_1_5", options, &output)?;
        validate(out, &output)?;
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
