fn main() -> shader_build::Result<()> {
    let modules = [
        (pt::SHADER_DIR, "pt"),
        (brdf::SHADER_DIR, "brdf"),
        (shader_math::SHADER_DIR, "math"),
        (sampling::SHADER_DIR, "sampling"),
    ];
    let out = shader_build::output_dir(&modules)?;
    println!("cargo:rustc-check-cfg=cfg(shader_debug_info)");
    if shader_build::emits_debug_info(&out) {
        println!("cargo:rustc-cfg=shader_debug_info");
    }
    for (pass, name) in [
        "vbuffer",
        "initial",
        "temporal_retrace",
        "temporal_resample",
        "spatial_workload",
        "spatial_retrace",
        "spatial_shift",
        "spatial_resample",
        "miss",
        "hit",
    ]
    .iter()
    .enumerate()
    {
        let (entry, stage) = match *name {
            "miss" => ("miss_main", "miss"),
            "hit" => ("closest_hit_main", "closesthit"),
            _ => ("raygen_main", "raygeneration"),
        };
        let define = format!("-DPASS={pass}");
        shader_build::compile_entry(
            &out,
            "shaders/restir.slang",
            entry,
            stage,
            "spirv_1_5",
            &[
                "-emit-spirv-directly",
                "-I",
                pt::SHADER_DIR,
                "-I",
                brdf::SHADER_DIR,
                "-I",
                shader_math::SHADER_DIR,
                "-I",
                sampling::SHADER_DIR,
                &define,
            ],
            &format!("{name}.spv"),
        )?;
    }
    Ok(())
}
