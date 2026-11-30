fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[(light_tree::SHADER_DIR, "light_tree")])?;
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
