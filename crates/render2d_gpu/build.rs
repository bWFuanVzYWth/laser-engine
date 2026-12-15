fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[])?;
    for stage in ["vertex", "fragment"] {
        shader_build::compile_entry(
            &out,
            "shaders/render2d.slang",
            &format!("{stage}_main"),
            stage,
            "spirv_1_5",
            &[],
            &format!("{stage}.spv"),
        )?;
    }
    shader_build::compile_entry(
        &out,
        "shaders/render2d.slang",
        "mitchell_main",
        "compute",
        "spirv_1_5",
        &[],
        "mitchell.spv",
    )?;
    shader_build::compile_entry(
        &out,
        "shaders/render2d.slang",
        "grid_main",
        "compute",
        "spirv_1_5",
        &[],
        "grid.spv",
    )?;
    Ok(())
}
