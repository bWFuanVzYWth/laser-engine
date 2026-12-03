fn main() -> Result<(), Box<dyn std::error::Error>> {
    shader_build::compile_module("color", &[])?;
    shader_build::compile_module("rgb_spectrum", &[])
}
