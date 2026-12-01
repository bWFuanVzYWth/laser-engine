fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[(light_tree::SHADER_DIR, "light_tree")])?;
    if std::env::var_os("CARGO_FEATURE_DISPLAY_TESTS").is_some() {
        println!("cargo:rerun-if-changed=test_support/display.slang");
        for (entry, stage) in [
            ("raygen_main", "raygeneration"),
            ("miss_main", "miss"),
            ("closest_hit_main", "closesthit"),
        ] {
            shader_build::compile_entry(
                &out,
                "test_support/display.slang",
                entry,
                stage,
                "spirv_1_5",
                &["-emit-spirv-directly"],
                &format!("fixture_{entry}.spv"),
            )?;
        }
    }
    shader_build::compile_entry(
        &out,
        "shaders/light_build.slang",
        "build_lights",
        "compute",
        "spirv_1_5",
        &["-I", light_tree::SHADER_DIR, "-emit-spirv-directly"],
        "light_build.spv",
    )?;
    shader_build::compile_entry(
        &out,
        "shaders/instances.slang",
        "expand_instances",
        "compute",
        "spirv_1_5",
        &["-emit-spirv-directly"],
        "instances.spv",
    )
}
