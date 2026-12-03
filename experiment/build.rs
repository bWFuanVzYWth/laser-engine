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
        "gather",
        "histogram_sort",
        "miss",
        "hit",
        "parallel_sort",
        "conditional_split",
    ]
    .iter()
    .enumerate()
    {
        let (entry, stage) = match *name {
            "parallel_sort" => ("compute_main", "compute"),
            "miss" => ("miss_main", "miss"),
            "hit" => ("closest_hit_main", "closesthit"),
            _ => ("raygen_main", "raygeneration"),
        };
        let split = *name == "conditional_split";
        let define = if split {
            "-DSPLIT_PATHS=1".to_owned()
        } else {
            format!("-DPASS={pass}")
        };
        shader_build::compile_entry(
            &out,
            if split {
                "shaders/conditional_split.slang"
            } else {
                "shaders/restir.slang"
            },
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
