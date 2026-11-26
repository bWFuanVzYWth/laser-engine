fn main() -> shader_build::Result<()> {
    let out = shader_build::output_dir(&[])?;
    for (entry, stage, filename) in [
        ("vertex_main", "vertex", "triangle.vert.spv"),
        ("fragment_main", "fragment", "triangle.frag.spv"),
    ] {
        shader_build::compile_entry(
            &out,
            "shaders/triangle.slang",
            entry,
            stage,
            "sm_6_0",
            &[],
            filename,
        )?;
    }
    Ok(())
}
