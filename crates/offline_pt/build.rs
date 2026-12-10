fn main() -> shader_build::Result<()> {
    shader_build::compile_module(
        "offline_pt",
        &[(sampling::SHADER_DIR, "sampling"), (pt::SHADER_DIR, "pt")],
    )
}
