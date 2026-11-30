fn main() -> shader_build::Result<()> {
    let imports = [(shader_math::SHADER_DIR, "math")];
    shader_build::compile_module("openpbr_api", &imports)?;
    shader_build::compile_module("openpbr_flow", &imports)?;
    if std::env::var_os("CARGO_FEATURE_GPU_TESTS").is_some() {
        let out = shader_build::output_dir(&imports)?;
        shader_build::compile_entry(
            &out,
            "shaders/test_production.slang",
            "main",
            "compute",
            "spirv_1_4",
            &[
                "-I",
                "shaders",
                "-I",
                shader_math::SHADER_DIR,
                "-fp-mode",
                "precise",
                "-emit-spirv-directly",
            ],
            "production.spv",
        )?;
        for capability in 0..8 {
            let define = format!("-DOPENPBR_CAPABILITY={capability}");
            shader_build::compile_entry(
                &out,
                "shaders/test_specialized.slang",
                "main",
                "compute",
                "spirv_1_4",
                &[
                    "-I",
                    "shaders",
                    "-I",
                    shader_math::SHADER_DIR,
                    "-fp-mode",
                    "precise",
                    "-emit-spirv-directly",
                    &define,
                ],
                &format!("specialized-{capability}.spv"),
            )?;
        }
    }
    Ok(())
}
