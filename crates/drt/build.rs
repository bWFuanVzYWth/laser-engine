#[path = "build/aces_tables.rs"]
mod aces_tables;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?);
    println!("cargo:rerun-if-changed=build/aces_tables.rs");
    aces_tables::generate(&out.join("aces2_tables.slang"))?;
    shader_build::compile_module("drt", &[(color::SHADER_DIR, "color")])?;
    println!("cargo:rustc-check-cfg=cfg(shader_debug_info)");
    if shader_build::emits_debug_info(&out) {
        println!("cargo:rustc-cfg=shader_debug_info");
    }
    for (define, output) in [
        ("-DDISPLAY_CLAMP=0", "display.spv"),
        ("-DDISPLAY_CLAMP=1", "display_clamp.spv"),
    ] {
        shader_build::compile_entry(
            &out,
            "shaders/display.slang",
            "display_main",
            "compute",
            "spirv_1_5",
            &[
                define,
                "-emit-spirv-directly",
                "-I",
                out.to_str().ok_or("invalid shader output path")?,
                "-I",
                color::SHADER_DIR,
            ],
            output,
        )?;
    }
    Ok(())
}
