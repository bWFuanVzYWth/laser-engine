fn main() -> shader_build::Result<()> {
    let imports = [(ray_geometry::SHADER_DIR, "ray_geometry")];
    shader_build::compile_module("pt", &imports)?;
    // 旧调用者只传 pt::SHADER_DIR。把重导出的模块与 pt 一起提供给 Slang。
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    std::fs::copy(
        std::path::Path::new(ray_geometry::SHADER_DIR).join("ray_geometry.slang-module"),
        out.join("ray_geometry.slang-module"),
    )?;
    Ok(())
}
