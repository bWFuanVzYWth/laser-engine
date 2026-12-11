fn main() -> shader_build::Result<()> {
    shader_build::compile_module("vcm", &[])?;
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    shader_build::compile_entry(
        &out,
        "shaders/index.slang",
        "compute_main",
        "compute",
        "spirv_1_5",
        &[
            "-I",
            out.to_str().ok_or("non-UTF-8 VCM output path")?,
            "-emit-spirv-directly",
        ],
        "vcm_index.spv",
    )?;
    println!("cargo:rerun-if-env-changed=SPIRV_VAL");
    if let Some(validator) = std::env::var_os("SPIRV_VAL") {
        let status = std::process::Command::new(validator)
            .args(["--target-env", "vulkan1.2"])
            .arg(out.join("vcm_index.spv"))
            .status()?;
        if !status.success() {
            return Err("SPIR-V validation failed: vcm_index.spv".into());
        }
    }
    Ok(())
}
