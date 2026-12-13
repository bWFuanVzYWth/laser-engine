fn main() -> shader_build::Result<()> {
    let imports = [(shader_math::SHADER_DIR, "math")];
    shader_build::compile_module("api", &imports)?;
    shader_build::compile_module("flow", &imports)?;
    if std::env::var_os("CARGO_FEATURE_SPECTRUM").is_some() {
        shader_build::compile_module(
            "spectral",
            &[
                (shader_math::SHADER_DIR, "math"),
                (color::SHADER_DIR, "rgb_spectrum"),
            ],
        )?;
    }
    if std::env::var_os("CARGO_FEATURE_GPU_TESTS").is_some() {
        println!("cargo:rerun-if-changed=tests/fixture.slang");
        println!("cargo:rerun-if-changed=tests/production.slang");
        println!("cargo:rerun-if-changed=tests/opaque_reference.slang");
        println!("cargo:rerun-if-changed=tests/specialized_entry.slang");
        println!("cargo:rerun-if-changed=tests/spectral_entry.slang");
        println!("cargo:rerun-if-changed=tests/bidirectional.slang");
        println!("cargo:rerun-if-changed=../pt/shaders");
        println!("cargo:rerun-if-changed=../ray_geometry/shaders");
        let out = shader_build::output_dir(&imports)?;
        let compile = |source, output: &str, define: Option<&str>| {
            let mut options = vec![
                "-I",
                "shaders",
                "-I",
                "tests",
                "-I",
                shader_math::SHADER_DIR,
                "-I",
                color::SHADER_DIR,
                "-I",
                "../pt/shaders",
                "-I",
                "../ray_geometry/shaders",
                "-emit-spirv-directly",
            ];
            options.extend(define);
            shader_build::compile_entry(
                &out,
                source,
                "main",
                "compute",
                "spirv_1_4",
                &options,
                output,
            )
        };
        compile("tests/production.slang", "production.spv", None)?;
        compile(
            "tests/production.slang",
            "production-hwss6.spv",
            Some("-DSPECTRAL_CHANNELS=6"),
        )?;
        compile("tests/spectral_entry.slang", "spectral.spv", None)?;
        compile("tests/bidirectional.slang", "bidirectional.spv", None)?;
        compile(
            "tests/bidirectional.slang",
            "bidirectional-hwss6.spv",
            Some("-DSPECTRAL_CHANNELS=6"),
        )?;
        for capability in 0..8 {
            compile(
                "tests/specialized_entry.slang",
                &format!("specialized-{capability}.spv"),
                Some(&format!("-DOPENPBR_CAPABILITY={capability}")),
            )?;
        }
    }
    Ok(())
}
