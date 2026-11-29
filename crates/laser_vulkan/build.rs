fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[])?;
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
