fn main() -> shader_build::Result<()> {
    let imports = [(ray_geometry::SHADER_DIR, "ray_geometry")];
    // pt 重导出 ray_geometry。slangc 也会搜索 OUT_DIR，先覆盖上次中断留下的旧模块或空文件。
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    std::fs::copy(
        std::path::Path::new(ray_geometry::SHADER_DIR).join("ray_geometry.slang-module"),
        out.join("ray_geometry.slang-module"),
    )?;
    shader_build::compile_module("pt", &imports)
}
