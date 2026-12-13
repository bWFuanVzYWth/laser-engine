fn main() -> shader_build::Result<()> {
    shader_build::configure_native_link();
    let out = shader_build::output_dir(&[])?;
    let status = shader_build::compiler()
        .args([
            "shaders/triangle.slang",
            "-target",
            "wgsl",
            "-entry",
            "vertex_main",
            "-stage",
            "vertex",
            "-entry",
            "fragment_main",
            "-stage",
            "fragment",
            "-o",
        ])
        .arg(out.join("triangle.wgsl"))
        .status()?;
    if !status.success() {
        return Err(format!("failed to compile triangle WGSL ({status})").into());
    }
    Ok(())
}
